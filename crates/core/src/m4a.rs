//! The encoder delay and padding of AAC in MP4 (M4A) files, which symphonia doesn't trim.
//!
//! Encoders name them in one of two places: iTunes's `iTunSMPB` tag (Apple's encoders), or the
//! audio track's edit list (ffmpeg and most others). Only the `moov` box is read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What to keep of the decoded audio, in frames at the track's sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Trim {
    /// Frames to drop from the start.
    pub start: u64,
    /// Frames to keep after that, when the file says.
    pub frames: Option<u64>,
    /// The track's timescale, which both counts are in: usually its sample rate.
    pub timescale: u32,
}

impl Trim {
    /// The counts in frames at `rate`.
    pub fn at_rate(self, rate: u32) -> (usize, Option<usize>) {
        let scale = |n: u64| {
            if self.timescale == rate || self.timescale == 0 {
                n as usize
            } else {
                ((n as u128 * rate as u128 + self.timescale as u128 / 2) / self.timescale as u128) as usize
            }
        };
        (scale(self.start), self.frames.map(scale))
    }
}

/// Movies larger than this keep their `moov` unread: no real audio file comes close.
const MAX_MOOV: u64 = 64 << 20;

/// Reads the trim of the first audio track of the MP4 file at `path`, if it names one.
pub(crate) fn trim(path: &Path) -> Option<Trim> {
    let moov = read_moov(path)?;
    let (start, frames, timescale) = parse(&moov)?;
    (start > 0 || frames.is_some()).then_some(Trim {
        start,
        frames,
        timescale,
    })
}

fn read_moov(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut at = 0u64;
    while at + 8 <= len {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head[..8]).ok()?;
        let mut size = u32::from_be_bytes(head[..4].try_into().ok()?) as u64;
        let mut header = 8;
        if size == 1 {
            file.read_exact(&mut head[8..]).ok()?;
            size = u64::from_be_bytes(head[8..].try_into().ok()?);
            header = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < header {
            return None;
        }
        if &head[4..8] == b"moov" {
            let body = size - header;
            if body > MAX_MOOV {
                return None;
            }
            let mut moov = vec![0; body as usize];
            file.read_exact(&mut moov).ok()?;
            return Some(moov);
        }
        at = at.checked_add(size)?;
    }
    None
}

/// The boxes directly inside `data`, as (type, body).
fn boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        if rest.len() < 8 {
            return None;
        }
        let mut size = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let kind = &rest[4..8];
        let mut header = 8;
        if size == 1 {
            size = usize::try_from(u64::from_be_bytes(rest.get(8..16)?.try_into().ok()?)).ok()?;
            header = 16;
        } else if size == 0 {
            size = rest.len();
        }
        if size < header || size > rest.len() {
            return None;
        }
        let body = &rest[header..size];
        rest = &rest[size..];
        Some((kind, body))
    })
}

fn child<'a>(data: &'a [u8], kind: &[u8]) -> Option<&'a [u8]> {
    boxes(data).find(|(k, _)| *k == kind).map(|(_, b)| b)
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be_u64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// The timescale of an `mvhd` or `mdhd` body.
fn timescale(body: &[u8]) -> Option<u32> {
    be_u32(body, if body.first()? == &1 { 20 } else { 12 })
}

/// The frames to drop and to keep, at the audio track's media timescale (its sample rate).
fn parse(moov: &[u8]) -> Option<(u64, Option<u64>, u32)> {
    let movie_scale = timescale(child(moov, b"mvhd")?)?;
    let track = boxes(moov)
        .filter(|(k, _)| *k == b"trak")
        .map(|(_, b)| b)
        .find(|t| is_audio(t).unwrap_or(false))?;
    let mdhd = child(child(track, b"mdia")?, b"mdhd")?;
    let media_scale = timescale(mdhd)?;
    let (start, frames) = match itunsmpb(moov) {
        Some(smpb) => smpb,
        None => edit_list(child(child(track, b"edts")?, b"elst")?, movie_scale, media_scale)?,
    };
    Some((start, frames, media_scale))
}

fn is_audio(track: &[u8]) -> Option<bool> {
    let hdlr = child(child(track, b"mdia")?, b"hdlr")?;
    Some(hdlr.get(8..12)? == b"soun")
}

/// Reads a single-segment edit list: its media time is the delay, its duration the length. Lists
/// with more segments, or with empty edits that insert silence, are left alone.
fn edit_list(elst: &[u8], movie_scale: u32, media_scale: u32) -> Option<(u64, Option<u64>)> {
    if movie_scale == 0 {
        return None;
    }
    let version = *elst.first()?;
    if be_u32(elst, 4)? != 1 {
        return None;
    }
    let (duration, media_time) = if version == 1 {
        (be_u64(elst, 8)?, be_u64(elst, 16)? as i64)
    } else {
        (be_u32(elst, 8)? as u64, be_u32(elst, 12)? as i32 as i64)
    };
    if media_time < 0 {
        return None;
    }
    // The duration is in the movie's timescale; round it to the media's.
    let frames = (duration as u128 * media_scale as u128 + movie_scale as u128 / 2) / movie_scale as u128;
    Some((media_time as u64, (frames > 0).then_some(frames as u64)))
}

/// iTunes's gapless tag: `moov/udta/meta/ilst/----` named `iTunSMPB`, whose text holds hexadecimal
/// words: 0, the delay, the padding and the length in frames.
fn itunsmpb(moov: &[u8]) -> Option<(u64, Option<u64>)> {
    let meta = child(child(moov, b"udta")?, b"meta")?;
    // iTunes writes `meta` as a full box, with four bytes of version and flags first.
    let meta = if meta.get(..4)? == [0; 4] {
        &meta[4..]
    } else {
        meta
    };
    let ilst = child(meta, b"ilst")?;
    let text = boxes(ilst).filter(|(k, _)| *k == b"----").find_map(|(_, item)| {
        let name = child(item, b"name")?;
        (name.get(4..)? == b"iTunSMPB").then(|| child(item, b"data"))?
    })?;
    // The data box starts with a type and a locale.
    let text = std::str::from_utf8(text.get(8..)?).ok()?;
    let words: Vec<u64> = text
        .split_whitespace()
        .map(|w| u64::from_str_radix(w, 16))
        .collect::<Result<_, _>>()
        .ok()?;
    let (delay, length) = (*words.get(1)?, *words.get(3)?);
    Some((delay, (length > 0).then_some(length)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn header_box(kind: &[u8; 4], scale: u32) -> Vec<u8> {
        // Version 0: version and flags, creation and modification times, then the timescale.
        let mut body = vec![0; 12];
        body.extend_from_slice(&scale.to_be_bytes());
        body.extend_from_slice(&[0; 8]);
        atom(kind, &body)
    }

    fn track(handler: &[u8; 4], elst: Option<Vec<u8>>) -> Vec<u8> {
        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0; 12]);
        let mdia = [header_box(b"mdhd", 44_100), atom(b"hdlr", &hdlr)].concat();
        let mut body = Vec::new();
        if let Some(elst) = elst {
            body.extend(atom(b"edts", &atom(b"elst", &elst)));
        }
        body.extend(atom(b"mdia", &mdia));
        atom(b"trak", &body)
    }

    fn elst_v0(duration: u32, media_time: i32) -> Vec<u8> {
        let mut e = vec![0, 0, 0, 0];
        e.extend_from_slice(&1u32.to_be_bytes());
        e.extend_from_slice(&duration.to_be_bytes());
        e.extend_from_slice(&media_time.to_be_bytes());
        e.extend_from_slice(&[0, 1, 0, 0]); // rate 1.0
        e
    }

    fn smpb(text: &str) -> Vec<u8> {
        let mut name = vec![0; 4];
        name.extend_from_slice(b"iTunSMPB");
        let mut mean = vec![0; 4];
        mean.extend_from_slice(b"com.apple.iTunes");
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
        data.extend_from_slice(text.as_bytes());
        let item = [atom(b"mean", &mean), atom(b"name", &name), atom(b"data", &data)].concat();
        let mut meta = vec![0; 4];
        meta.extend(atom(b"ilst", &atom(b"----", &item)));
        atom(b"udta", &atom(b"meta", &meta))
    }

    #[test]
    fn reads_the_edit_list() {
        // ffmpeg's AAC: skip 1024 priming frames, play 441000. The movie's timescale may differ.
        let moov = [
            header_box(b"mvhd", 44_100),
            track(b"soun", Some(elst_v0(441_000, 1024))),
        ]
        .concat();
        assert_eq!(parse(&moov), Some((1024, Some(441_000), 44_100)));
        let moov = [
            header_box(b"mvhd", 1000),
            track(b"soun", Some(elst_v0(10_000, 1024))),
        ]
        .concat();
        assert_eq!(parse(&moov), Some((1024, Some(441_000), 44_100)));
        // A video track before the audio one is passed over.
        let moov = [
            header_box(b"mvhd", 1000),
            track(b"vide", Some(elst_v0(10_000, 0))),
            track(b"soun", Some(elst_v0(10_000, 2048))),
        ]
        .concat();
        assert_eq!(parse(&moov), Some((2048, Some(441_000), 44_100)));
        // An empty edit, which inserts silence, is left alone, as is a file with no edit list.
        let moov = [
            header_box(b"mvhd", 1000),
            track(b"soun", Some(elst_v0(10_000, -1))),
        ]
        .concat();
        assert_eq!(parse(&moov), None);
        let moov = [header_box(b"mvhd", 1000), track(b"soun", None)].concat();
        assert_eq!(parse(&moov), None);
    }

    #[test]
    fn reads_the_itunes_tag() {
        // afconvert's AAC: a delay of 2112, padding of 280 and 441000 frames, and no edit list.
        let text = " 00000000 00000840 00000118 000000000006BAA8 00000000 00000000";
        let moov = [header_box(b"mvhd", 44_100), track(b"soun", None), smpb(text)].concat();
        assert_eq!(parse(&moov), Some((2112, Some(441_000), 44_100)));
        // The tag wins over an edit list.
        let moov = [
            header_box(b"mvhd", 44_100),
            track(b"soun", Some(elst_v0(441_000, 1024))),
            smpb(text),
        ]
        .concat();
        assert_eq!(parse(&moov), Some((2112, Some(441_000), 44_100)));
        let moov = [header_box(b"mvhd", 44_100), track(b"soun", None), smpb("not hex")].concat();
        assert_eq!(parse(&moov), None);
    }

    #[test]
    fn converts_to_the_decoded_rate() {
        let trim = Trim {
            start: 2112,
            frames: Some(441_000),
            timescale: 44_100,
        };
        assert_eq!(trim.at_rate(44_100), (2112, Some(441_000)));
        // HE-AAC decodes at twice its track's rate.
        assert_eq!(trim.at_rate(88_200), (4224, Some(882_000)));
    }

    #[test]
    fn finds_the_movie_box_in_a_file() {
        let dir = std::env::temp_dir().join(format!("audio3ditor-test-m4a-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.m4a");
        let moov = [
            header_box(b"mvhd", 44_100),
            track(b"soun", Some(elst_v0(441_000, 1024))),
        ]
        .concat();
        let bytes = [
            atom(b"ftyp", b"M4A \0\0\0\0"),
            atom(b"mdat", &[0; 100]),
            atom(b"moov", &moov),
        ]
        .concat();
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(
            trim(&file),
            Some(Trim {
                start: 1024,
                frames: Some(441_000),
                timescale: 44_100,
            })
        );
        std::fs::write(&file, b"not an mp4").unwrap();
        assert_eq!(trim(&file), None);
    }
}
