//! What a video file says about itself. Only its description is read; the picture is never decoded, because
//! the decoder of macOS gets stuck when many videos are asked for a frame.

use crate::disk::Reader;
use crate::raw::Bytes;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The description is usually at the very end, so little is read from the beginning.
const START: usize = 4 << 10;
const COVER_MAX: usize = 16 << 20;
/// Seconds between the years 1904 and 1970.
const MAC_TIME: i64 = 2_082_844_800;

#[derive(Debug, Default, PartialEq)]
pub struct Movie {
    /// As it is shown, with the rotation applied.
    pub size: [u32; 2],
    pub seconds: f64,
    /// Unix seconds.
    pub taken: Option<i64>,
    /// Where in the file the picture stored by its maker lies.
    cover: Option<Range<usize>>,
}

type Kind = [u8; 4];

/// The boxes lying next to each other: their kinds and contents.
fn boxes(b: &(impl Bytes + ?Sized), r: Range<usize>) -> Vec<(Kind, Range<usize>)> {
    let mut out = Vec::new();
    let mut at = r.start;
    while at + 8 <= r.end && out.len() < 4096 {
        let Some(h) = b.get(at, 8) else { break };
        let kind = [h[4], h[5], h[6], h[7]];
        let (head, len) = match be32(&h) {
            0 => (8, r.end - at),
            1 => match b.get(at + 8, 8) {
                Some(l) => (16, usize::try_from(be64(&l)).unwrap_or(usize::MAX)),
                None => break,
            },
            n => (8, n as usize),
        };
        if len < head || len > r.end - at {
            break;
        }
        out.push((kind, at + head..at + len));
        at += len;
    }
    out
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be64(b: &[u8]) -> u64 {
    (be32(b) as u64) << 32 | be32(&b[4..]) as u64
}

fn inside(b: &(impl Bytes + ?Sized), r: Range<usize>, kind: &Kind) -> Option<Range<usize>> {
    boxes(b, r).into_iter().find(|(k, _)| k == kind).map(|(_, r)| r)
}

pub fn read(b: &(impl Bytes + ?Sized)) -> Option<Movie> {
    let all = inside(b, 0..b.size(), b"moov")?;
    let mut out = Movie::default();
    let mut scale = 0;
    for (kind, r) in boxes(b, all) {
        match &kind {
            b"mvhd" => (out.seconds, out.taken, scale) = header(b, r).unwrap_or_default(),
            // Recorded in parts: the whole length is written apart.
            b"mvex" if out.seconds == 0.0 && scale > 0 => {
                let long = inside(b, r, b"mehd").and_then(|r| {
                    let h = b.get(r.start, r.len().min(12))?;
                    if *h.first()? == 1 { Some(be64(h.get(4..12)?)) } else { Some(be32(h.get(4..8)?) as u64) }
                });
                out.seconds = long.unwrap_or(0) as f64 / scale as f64;
            }
            b"trak" => {
                let size = inside(b, r, b"tkhd").and_then(|r| shown_size(b, r)).unwrap_or_default();
                if size[0] as u64 * size[1] as u64 > out.size[0] as u64 * out.size[1] as u64 {
                    out.size = size;
                }
            }
            b"meta" => notes(b, r, &mut out),
            b"udta" => {
                if let Some(r) = inside(b, r, b"meta") {
                    notes(b, r, &mut out);
                }
            }
            _ => {}
        }
    }
    // Cameras without a clock write the beginning of 1904.
    out.taken = out.taken.filter(|s| *s > 300_000_000);
    Some(out)
}

fn header(b: &(impl Bytes + ?Sized), r: Range<usize>) -> Option<(f64, Option<i64>, u32)> {
    let h = b.get(r.start, r.len().min(32))?;
    let (made, scale, long) = if *h.first()? == 1 {
        (be64(h.get(4..12)?), be32(h.get(20..24)?), be64(h.get(24..32)?))
    } else {
        (be32(h.get(4..8)?) as u64, be32(h.get(12..16)?), be32(h.get(16..20)?) as u64)
    };
    let secs = if scale > 0 { long as f64 / scale as f64 } else { 0.0 };
    Some((secs, i64::try_from(made).ok().map(|s| s - MAC_TIME), scale))
}

fn shown_size(b: &(impl Bytes + ?Sized), r: Range<usize>) -> Option<[u32; 2]> {
    let long = r.len().min(96);
    let h = b.get(r.start, long)?;
    let m = if *h.first()? == 1 { 52 } else { 40 };
    let turned = be32(h.get(m..m + 4)?) == 0 && be32(h.get(m + 4..m + 8)?) != 0;
    let (w, t) = (be32(h.get(m + 36..m + 40)?) >> 16, be32(h.get(m + 40..m + 44)?) >> 16);
    Some(if turned { [t, w] } else { [w, t] })
}

/// The date with a time zone written by phones and the picture stored by the maker.
fn notes(b: &(impl Bytes + ?Sized), r: Range<usize>, out: &mut Movie) {
    // In an MP4 there are four more bytes in front, in a MOV there are not.
    let plain = b.get(r.start, r.len().min(8)).is_some_and(|h| h.get(4..8) == Some(b"hdlr"));
    let all = boxes(b, if plain { r } else { (r.start + 4).min(r.end)..r.end });
    let part = |kind: &Kind| all.iter().find(|(k, _)| k == kind).map(|(_, r)| r.clone());
    let names: Vec<Vec<u8>> = part(b"keys")
        .map(|r| boxes(b, (r.start + 8).min(r.end)..r.end))
        .unwrap_or_default()
        .into_iter()
        .map(|(_, r)| b.get(r.start, r.len().min(80)).map_or(Vec::new(), |n| n.into_owned()))
        .collect();
    for (kind, r) in part(b"ilst").map(|r| boxes(b, r)).unwrap_or_default() {
        let name = (be32(&kind) as usize).checked_sub(1).and_then(|n| names.get(n)).map_or(&b""[..], |n| n);
        let Some(value) = inside(b, r, b"data").filter(|r| r.len() > 8).map(|r| r.start + 8..r.end) else { continue };
        if name == b"com.apple.quicktime.creationdate" {
            let t = b.get(value.start, value.len().min(40));
            out.taken = t.and_then(|t| unix(std::str::from_utf8(&t).ok()?)).or(out.taken);
        } else if &kind == b"covr" || name == b"com.apple.quicktime.artwork" {
            out.cover = Some(value).filter(|r| r.len() <= COVER_MAX);
        }
    }
}

/// `2024-06-30T18:05:09+0200` as unix seconds.
fn unix(s: &str) -> Option<i64> {
    let n = |r: Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // Days from the calendar that starts in March, so the leap day is the last one.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719_468;
    let zone: String = s.get(19..)?.chars().filter(|c| *c != ':').collect();
    let away = match zone.as_bytes().first() {
        Some(b'+' | b'-') => {
            let v = zone.get(1..3)?.parse::<i64>().ok()? * 3600 + zone.get(3..5)?.parse::<i64>().ok()? * 60;
            if zone.starts_with('-') { -v } else { v }
        }
        _ => 0,
    };
    Some(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)? - away)
}

pub fn of(path: &Path) -> Option<Movie> {
    read(&Reader::open(path, START)?)
}

/// What is known about the video and the picture that came with it: inside the file or next to it from the camera.
pub fn with_cover(path: &Path) -> (Movie, Option<Vec<u8>>) {
    let r = Reader::open(path, START);
    let m = r.as_ref().and_then(|r| read(r)).unwrap_or_default();
    let own = m.cover.clone().and_then(|c| r.as_ref()?.take(c.start, c.len()));
    (m, own.or_else(|| beside(path).iter().find_map(|p| std::fs::read(p).ok())))
}

fn beside(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.with_extension("THM"), path.with_extension("thm")];
    // Sony keeps them in a folder next to the one with videos.
    if let (Some(d), Some(n)) = (path.parent().and_then(Path::parent), path.file_stem()) {
        out.push(d.join("THMBNL").join(format!("{}T01.JPG", n.to_string_lossy())));
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn wrap(kind: &[u8], inner: &[u8]) -> Vec<u8> {
        [&(inner.len() as u32 + 8).to_be_bytes()[..], kind, inner].concat()
    }

    /// A video upright on the phone, made on 30 June 2024, 12 seconds long.
    pub fn sample(cover: Option<&[u8]>) -> Vec<u8> {
        let n = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let mvhd = wrap(b"mvhd", &n(&[0, (MAC_TIME + 1_600_000_000) as u32, 0, 600, 7200]));
        let mut t = vec![0; 10];
        t.extend([0, 1 << 16, 0, (-(1i32 << 16)) as u32, 0, 0, 0, 0, 1 << 30, 1920 << 16, 1080 << 16]);
        let trak = wrap(b"trak", &wrap(b"tkhd", &n(&t)));
        let key = wrap(b"mdta", b"com.apple.quicktime.creationdate");
        let keys = wrap(b"keys", &[n(&[0, 1]), key].concat());
        let date = wrap(b"data", &[n(&[1, 0]), b"2024-06-30T18:05:09+0200".to_vec()].concat());
        let meta = wrap(b"meta", &[wrap(b"hdlr", &[0; 24]), keys, wrap(b"ilst", &wrap(&[0, 0, 0, 1], &date))].concat());
        let udta = cover.map_or(Vec::new(), |c| {
            let covr = wrap(b"covr", &wrap(b"data", &[n(&[13, 0]), c.to_vec()].concat()));
            wrap(b"udta", &wrap(b"meta", &[n(&[0]), wrap(b"hdlr", &[0; 24]), wrap(b"ilst", &covr)].concat()))
        });
        // The data has the long form of length.
        let mdat = [&n(&[1])[..], b"mdat", &1016u64.to_be_bytes(), &[7; 1000]].concat();
        [wrap(b"ftyp", b"qt  "), mdat, wrap(b"moov", &[mvhd, trak, meta, udta].concat())].concat()
    }

    #[test]
    fn a_video_describes_itself() {
        let b = sample(Some(b"picture"));
        let m = read(&b[..]).unwrap();
        assert_eq!((m.size, m.seconds, m.taken), ([1080, 1920], 12.0, Some(1_719_763_509)));
        assert_eq!(&b[m.cover.unwrap()], b"picture");
        assert_eq!(read(&sample(None)[..]).unwrap().cover, None);
        assert_eq!(unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix("2000-02-29T00:00:00-01:30"), Some(951_787_800));
    }

    #[test]
    fn a_damaged_video_does_no_harm() {
        let b = sample(Some(b"picture"));
        for n in 0..b.len() {
            read(&b[..n]);
            let mut c = b.clone();
            c[n] = 255;
            read(&c[..]);
        }
    }

    /// Compares with what macOS says: `VIDEOS=<folder> … real_videos --ignored --nocapture`. Nothing is written.
    #[test]
    #[ignore]
    fn real_videos() {
        for e in std::fs::read_dir(std::env::var_os("VIDEOS").unwrap()).unwrap().flatten() {
            let p = e.path();
            let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
            if crate::decode::VIDEO.contains(&&*ext) {
                let t = std::time::Instant::now();
                let (m, c) = with_cover(&p);
                println!("{:?} {:?} {:.1} {:?} cover {:?} {:.1?}", p, m.size, m.seconds, m.taken, c.map(|c| c.len()), t.elapsed());
            }
        }
    }

    /// Many at once from all sides, as when a folder full of videos is opened: `VIDEOS=<folder> … --ignored`.
    #[test]
    #[ignore]
    fn many_videos_do_not_get_stuck() {
        let all: Vec<_> = std::fs::read_dir(std::env::var_os("VIDEOS").unwrap())
            .unwrap()
            .flatten()
            .filter_map(|e| crate::scan::make_item(e.path(), e.metadata().ok()?.len(), 1, 1, 1, false))
            .filter(|i| i.kind == crate::decode::Kind::Video)
            .collect();
        let start = std::time::Instant::now();
        std::thread::scope(|s| {
            for n in 0..40 {
                let all = &all;
                s.spawn(move || {
                    for i in all.iter().cycle().skip(n).take(all.len() * 20) {
                        crate::decode::meta(i).unwrap();
                        crate::thumbs::make(i, crate::thumbs::Tier::Mini, None, false, &|| true).unwrap();
                    }
                });
            }
        });
        let ps = std::process::Command::new("ps").args(["-M", "-p", &std::process::id().to_string()]).output().unwrap();
        let threads = String::from_utf8_lossy(&ps.stdout).lines().count() - 1;
        println!("{} videos, {} reads, {:.1?}, {threads} threads left", all.len(), all.len() * 1600, start.elapsed());
        assert!(threads < 60 && start.elapsed().as_secs() < 30);
    }
}
