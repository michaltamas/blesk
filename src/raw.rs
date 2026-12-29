//! Finding the ready-made JPEG preview inside a RAW file.
//! The camera stores it there itself, so a RAW can be shown without lengthy developing.
//! Only a few pages of the file are read, not the whole 80 MB.

use std::borrow::Cow;

/// Where to read from. Over the network this way only what is really needed is transferred.
pub trait Bytes {
    fn size(&self) -> usize;
    fn get(&self, off: usize, n: usize) -> Option<Cow<'_, [u8]>>;
}

impl Bytes for [u8] {
    fn size(&self) -> usize {
        self.len()
    }
    fn get(&self, off: usize, n: usize) -> Option<Cow<'_, [u8]>> {
        self.get(off..off.checked_add(n)?).map(Cow::Borrowed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jpeg {
    pub off: usize,
    pub len: usize,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Default)]
pub struct Embedded {
    pub jpegs: Vec<Jpeg>,
    /// Orientation recorded in the file (the preview itself often lacks it).
    pub orientation: u16,
    /// Largest image size stated in the file, unrotated.
    pub sensor: [u32; 2],
    /// Date taken from EXIF.
    pub taken: Option<String>,
    /// Filled in only when it was asked for, because it may lie further in the file.
    pub more: Option<More>,
}

/// What a photo can be searched by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct More {
    pub camera: String,
    pub lens: String,
    /// Latitude and longitude in degrees.
    pub place: Option<[f32; 2]>,
}

impl Embedded {
    fn new() -> Self {
        Self { orientation: 1, ..Default::default() }
    }

    /// The smallest preview that still covers `need` pixels, otherwise the largest.
    /// Tiny previews (160 px) are too coarse for normal viewing.
    pub fn best(&self, need: u32) -> Option<Jpeg> {
        let long = |j: &Jpeg| j.w.max(j.h);
        let usable = || self.jpegs.iter().filter(|j| long(j) >= need.min(320));
        usable()
            .filter(|j| long(j) >= need)
            .min_by_key(|j| long(j))
            .or_else(|| usable().max_by_key(|j| long(j)))
            .copied()
    }

    /// Actual size of the photo after rotation.
    pub fn full(&self) -> [u32; 2] {
        let [w, h] = self.sensor;
        if self.orientation >= 5 { [h, w] } else { [w, h] }
    }
}

pub fn embedded<B: Bytes + ?Sized>(d: &B) -> Embedded {
    let mut out = header(d);
    let jpeg = d.get(0, 2).is_some_and(|b| *b == [0xFF, 0xD8]);
    if !jpeg && out.best(320).is_none() {
        scan(d, &mut out);
    }
    out
}

/// Only what is written in the headers, without searching the data.
pub fn header<B: Bytes + ?Sized>(d: &B) -> Embedded {
    read(d, false)
}

/// The header with the camera, the lens and the place.
pub fn whole_header<B: Bytes + ?Sized>(d: &B) -> Embedded {
    read(d, true)
}

fn read<B: Bytes + ?Sized>(d: &B, more: bool) -> Embedded {
    let mut out = Embedded::new();
    out.more = more.then(More::default);
    let head = d.get(0, 16.min(d.size())).unwrap_or_default();
    if head.starts_with(&[0xFF, 0xD8]) {
        jpeg_previews(d, 0, &mut out);
        return out;
    }
    if head.starts_with(b"FUJIFILMCCD-RAW") {
        // RAF: position and length of the preview are at a fixed place in the header.
        if let (Some(off), Some(len)) = (be32(d, 84), be32(d, 88)) {
            add(d, off as usize, len as usize, &mut out);
            // Orientation and date are carried only by the embedded JPEG.
            let mut inner = Embedded::new();
            inner.more = out.more.take();
            jpeg_previews(d, off as usize, &mut inner);
            out.orientation = inner.orientation;
            out.taken = inner.taken;
            out.more = inner.more;
            // The image dimensions are in a short list right after the preview.
            out.sensor = be32(d, 92).and_then(|at| raf_size(d, at as usize)).unwrap_or_default();
        }
    } else {
        tiff(d, 0, &mut out);
    }
    out
}

/// Width and height from Fuji's own list of records: tag, length, value.
fn raf_size<B: Bytes + ?Sized>(d: &B, at: usize) -> Option<[u32; 2]> {
    let two = |p: usize| {
        let b = d.get(p, 4)?;
        Some([u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]])])
    };
    let mut p = at + 4;
    let mut whole = None;
    for _ in 0..be32(d, at)?.min(60) {
        let [tag, len] = two(p)?;
        if len >= 4 && matches!(tag, 0x0100 | 0x0111) {
            let [h, w] = two(p + 4)?.map(u32::from);
            let size = (w > 0 && h > 0).then_some([w, h]);
            // 0x0111 is the resulting photo, 0x0100 the whole sensor including margins.
            if tag == 0x0111 && size.is_some() {
                return size;
            }
            whole = size;
        }
        p += 4 + len as usize;
    }
    whole
}

fn add<B: Bytes + ?Sized>(d: &B, off: usize, len: usize, out: &mut Embedded) {
    if off >= d.size() || len < 100.min(d.size()) {
        return;
    }
    let len = len.min(d.size() - off);
    if let Some((w, h)) = jpeg_size(d, off) {
        let j = Jpeg { off, len, w, h };
        if !out.jpegs.contains(&j) {
            out.jpegs.push(j);
        }
    }
}

/// Walks the JPEG segments up to the image dimensions. `f` gets the marker, start and length of the body.
pub fn segments<B: Bytes + ?Sized>(
    d: &B,
    at: usize,
    mut f: impl FnMut(u8, usize, usize),
) -> Option<(u32, u32)> {
    if d.get(at, 3)?.as_ref() != [0xFF, 0xD8, 0xFF] {
        return None;
    }
    let mut p = at + 2;
    for _ in 0..400 {
        let h = d.get(p, 4)?;
        let (m, len) = (h[1], u16::from_be_bytes([h[2], h[3]]) as usize);
        if h[0] != 0xFF {
            return None;
        }
        match m {
            0xFF => {
                p += 1;
                continue;
            }
            0xC0..=0xC2 => {
                let b = d.get(p + 4, 6)?;
                let h = u16::from_be_bytes([b[1], b[2]]) as u32;
                let w = u16::from_be_bytes([b[3], b[4]]) as u32;
                return (b[0] == 8 && matches!(b[5], 1 | 3) && w > 0 && h > 0).then_some((w, h));
            }
            // Lossless JPEG is the raw data in CR2 and DNG, not a preview.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xD9 | 0xDA => return None,
            _ => f(m, p + 4, len.saturating_sub(2)),
        }
        p += 2 + len.max(2);
    }
    None
}

/// Dimensions of an ordinary JPEG at the given place.
pub fn jpeg_size<B: Bytes + ?Sized>(d: &B, at: usize) -> Option<(u32, u32)> {
    segments(d, at, |_, _, _| {})
}

/// Cameras add smaller previews to a JPEG too: a tiny one in EXIF, a larger one under the MPF marker.
fn jpeg_previews<B: Bytes + ?Sized>(d: &B, at: usize, out: &mut Embedded) {
    let mut exif = None;
    let mut multi = None;
    let size = segments(d, at, |m, body, len| {
        let is = |t: &[u8]| len > t.len() && d.get(body, t.len()).is_some_and(|b| *b == *t);
        if m == 0xE1 && exif.is_none() && is(b"Exif\0\0") {
            exif = Some(body + 6);
        } else if m == 0xE2 && is(b"MPF\0") {
            multi = Some(body + 4);
        }
    });
    if let Some(base) = exif {
        tiff(d, base, out);
    }
    if let Some(base) = multi {
        mpf(d, base, out);
    }
    if let Some((w, h)) = size {
        out.sensor = [w, h];
    }
}

fn mpf<B: Bytes + ?Sized>(d: &B, base: usize, out: &mut Embedded) {
    let Some(r) = Reader::new(d, base) else { return };
    let read = || {
        let ifd = r.u32(4)? as usize;
        for i in 0..r.u16(ifd)?.min(50) as usize {
            let e = ifd + 2 + i * 12;
            if r.u16(e)? == 0xB002 {
                return Some((r.u32(e + 8)? as usize, r.u32(e + 4)? as usize / 16));
            }
        }
        None
    };
    let Some((at, n)) = read() else { return };
    for i in 1..n.min(8) {
        let e = at + i * 16;
        let (Some(kind), Some(len), Some(off)) = (r.u32(e), r.u32(e + 4), r.u32(e + 8)) else {
            return;
        };
        // 0x010001 and 0x010002 are downscaled copies; other types tend to be another shot (3D, panorama).
        if matches!(kind & 0xFF_FFFF, 0x01_0001 | 0x01_0002) && off > 0 {
            add(d, base + off as usize, len as usize, out);
        }
    }
}

pub fn be32<B: Bytes + ?Sized>(d: &B, p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(p, 4)?.as_ref().try_into().ok()?))
}

pub struct Reader<'a, B: ?Sized> {
    pub d: &'a B,
    /// Start of the TIFF block that addresses are relative to.
    pub base: usize,
    pub le: bool,
}

impl<'a, B: Bytes + ?Sized> Reader<'a, B> {
    pub fn new(d: &'a B, base: usize) -> Option<Self> {
        let le = match d.get(base, 2)?.as_ref() {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        Some(Self { d, base, le })
    }
    pub fn u16(&self, p: usize) -> Option<u16> {
        let b = self.d.get(self.base.checked_add(p)?, 2)?.as_ref().try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }
    pub fn u32(&self, p: usize) -> Option<u32> {
        let b = self.d.get(self.base.checked_add(p)?, 4)?.as_ref().try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }
    /// Integer values of one entry.
    pub fn values(&self, entry: usize) -> Option<Vec<u32>> {
        let size = match self.u16(entry + 2)? {
            3 => 2,
            4 | 13 => 4,
            _ => return Some(vec![]),
        };
        let n = (self.u32(entry + 4)? as usize).min(64);
        let at = if n * size <= 4 { entry + 8 } else { self.u32(entry + 8)? as usize };
        (0..n)
            .map(|i| if size == 2 { self.u16(at + i * 2).map(u32::from) } else { self.u32(at + i * 4) })
            .collect()
    }
    /// A short text of one entry.
    fn text(&self, entry: usize) -> Option<String> {
        let n = (self.u32(entry + 4)? as usize).min(120);
        if self.u16(entry + 2)? != 2 {
            return None;
        }
        let at = if n <= 4 { entry + 8 } else { self.u32(entry + 8)? as usize };
        let b = self.d.get(self.base.checked_add(at)?, n)?;
        let b = b.split(|c| *c == 0).next()?;
        let t = String::from_utf8_lossy(b).trim().to_owned();
        // Some cameras fill an unknown lens with dashes.
        t.chars().any(char::is_alphanumeric).then_some(t)
    }

    /// Degrees from the GPS block: the letter is in entry `side`, three fractions in entry `side + 1`.
    fn gps(&self, ifd: usize) -> Option<[f32; 2]> {
        let mut found = [None, None];
        let mut minus = [false; 2];
        for i in 0..self.u16(ifd)?.min(60) as usize {
            let e = ifd + 2 + i * 12;
            match self.u16(e)? {
                t @ (1 | 3) => minus[t as usize / 2] = matches!(self.text(e).as_deref(), Some("S" | "W")),
                t @ (2 | 4) if self.u32(e + 4)? == 3 => {
                    let at = self.u32(e + 8)? as usize;
                    let part = |n: usize| {
                        let (a, b) = (self.u32(at + n * 8)?, self.u32(at + n * 8 + 4)?);
                        (b > 0).then(|| a as f64 / b as f64)
                    };
                    found[t as usize / 2 - 1] = Some(part(0)? + part(1)? / 60.0 + part(2).unwrap_or(0.0) / 3600.0);
                }
                _ => {}
            }
        }
        let [Some(lat), Some(lon)] = found else { return None };
        // A camera without a signal writes zeros.
        let ok = lat <= 90.0 && lon <= 180.0 && (lat, lon) != (0.0, 0.0);
        ok.then(|| [if minus[0] { -lat } else { lat } as f32, if minus[1] { -lon } else { lon } as f32])
    }

    /// A date in the form "2024:05:01 12:33:10".
    fn date(&self, entry: usize) -> Option<String> {
        let at = self.base.checked_add(self.u32(entry + 8)? as usize)?;
        let b = self.d.get(at, 19)?;
        let ok = b[0].is_ascii_digit() && b[4] == b':' && b[7] == b':' && b[..4] != *b"0000";
        ok.then(|| String::from_utf8_lossy(&b).into_owned())
    }
}

/// Most RAW formats (ARW, CR2, NEF, DNG, ORF, RW2, PEF, SRW…) and EXIF too are a variant of TIFF.
fn tiff<B: Bytes + ?Sized>(d: &B, base: usize, out: &mut Embedded) {
    let Some(r) = Reader::new(d, base) else { return };
    let Some(first) = r.u32(4) else { return };
    let mut todo = vec![first as usize];
    let mut seen = Vec::new();
    let mut exif = [0, 0];
    while let Some(ifd) = todo.pop() {
        if ifd == 0 || seen.contains(&ifd) || seen.len() > 40 {
            continue;
        }
        seen.push(ifd);
        let Some(n) = r.u16(ifd) else { continue };
        if n > 1000 {
            continue;
        }
        let (mut off, mut len) = (None, None);
        let (mut strip, mut strip_len, mut comp) = (vec![], vec![], 0);
        let (mut w, mut h) = (0, 0);
        for i in 0..n as usize {
            let e = ifd + 2 + i * 12;
            let Some(tag) = r.u16(e) else { break };
            let v = r.values(e).unwrap_or_default();
            let one = v.first().copied();
            match tag {
                0x0100 => w = one.unwrap_or(0),
                0x0101 => h = one.unwrap_or(0),
                0x0103 => comp = one.unwrap_or(0),
                0x0111 => strip = v,
                0x0117 => strip_len = v,
                0x0112 if ifd == first as usize => out.orientation = one.unwrap_or(1) as u16,
                0x0201 => off = one,
                0x0202 => len = one,
                0x014A => todo.extend(v.iter().map(|x| *x as usize)),
                0x8769 => todo.extend(one.map(|x| x as usize)),
                0xA002 => exif[0] = one.unwrap_or(0),
                0xA003 => exif[1] = one.unwrap_or(0),
                0x0110 | 0xA434 | 0x8825 => {
                    if let Some(m) = &mut out.more {
                        match tag {
                            0x0110 if m.camera.is_empty() => m.camera = r.text(e).unwrap_or_default(),
                            0xA434 if m.lens.is_empty() => m.lens = r.text(e).unwrap_or_default(),
                            0x8825 => m.place = one.and_then(|x| r.gps(x as usize)).or(m.place),
                            _ => {}
                        }
                    }
                }
                0x9003 => out.taken = r.date(e).or(out.taken.take()),
                // Panasonic RW2 has a whole JPEG in a single entry.
                0x002E => {
                    if let (Some(n), Some(at)) = (r.u32(e + 4), r.u32(e + 8)) {
                        add(d, base + at as usize, n as usize, out);
                    }
                }
                _ => {}
            }
        }
        if w.max(h) > out.sensor[0].max(out.sensor[1]) {
            out.sensor = [w, h];
        }
        if let (Some(o), Some(l)) = (off, len) {
            add(d, base + o as usize, l as usize, out);
        }
        if (comp == 6 || comp == 7) && strip.len() == 1 && strip_len.len() == 1 {
            add(d, base + strip[0] as usize, strip_len[0] as usize, out);
        }
        if let Some(next) = r.u32(ifd + 2 + n as usize * 12) {
            todo.push(next as usize);
        }
    }
    // The sensor has a few extra rows at the edges; EXIF states the size of the photo itself.
    let near = |e: u32, s: u32| e <= s && e as f32 > s as f32 * 0.9;
    if near(exif[0], out.sensor[0]) && near(exif[1], out.sensor[1]) {
        out.sensor = exif;
    }
}

/// Fallback for CR3 and unknown formats: we look for a JPEG in the first megabytes.
fn scan<B: Bytes + ?Sized>(d: &B, out: &mut Embedded) {
    const STEP: usize = 1 << 20;
    let end = d.size().min(8 * STEP);
    let mut from = 0;
    while from < end && out.jpegs.len() < 6 {
        // Chunks overlap by two bytes so that a marker on the boundary is not lost.
        let n = (STEP + 2).min(d.size() - from);
        let Some(part) = d.get(from, n) else { return };
        for (i, w) in part.windows(3).enumerate() {
            if w == [0xFF, 0xD8, 0xFF]
                && let Some((w, h)) = jpeg_size(d, from + i)
                && w.max(h) >= 160
            {
                let len = (d.size() - from - i).min(12 << 20);
                let j = Jpeg { off: from + i, len, w, h };
                if !out.jpegs.iter().any(|o| o.off == j.off) {
                    out.jpegs.push(j);
                }
            }
        }
        from += STEP;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jpeg(w: u16, h: u16, sof: u8) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, sof, 0, 17, 8];
        v.extend(h.to_be_bytes());
        v.extend(w.to_be_bytes());
        v.push(3);
        v.extend([0; 112]);
        v
    }

    #[test]
    fn sizes() {
        assert_eq!(jpeg_size(&fake_jpeg(1616, 1080, 0xC0)[..], 0), Some((1616, 1080)));
        // Lossless raw data is not a preview.
        assert_eq!(jpeg_size(&fake_jpeg(1616, 1080, 0xC3)[..], 0), None);
        assert_eq!(jpeg_size(&b"nothing"[..], 0), None);
    }

    #[test]
    fn fuji_header() {
        let mut d = vec![0u8; 100];
        d[..15].copy_from_slice(b"FUJIFILMCCD-RAW");
        let j = fake_jpeg(1920, 1280, 0xC0);
        d[84..88].copy_from_slice(&100u32.to_be_bytes());
        d[88..92].copy_from_slice(&(j.len() as u32).to_be_bytes());
        d.extend(&j);
        let at = d.len() as u32;
        d[92..96].copy_from_slice(&at.to_be_bytes());
        d.extend(2u32.to_be_bytes());
        for (tag, h, w) in [(0x0100u16, 4182u16, 6384u16), (0x0111, 4160, 6240)] {
            for v in [tag, 4, h, w] {
                d.extend(v.to_be_bytes());
            }
        }
        let e = embedded(&d[..]);
        assert_eq!(e.sensor, [6240, 4160]);
        assert_eq!(e.jpegs.len(), 1);
        assert_eq!((e.jpegs[0].off, e.jpegs[0].w), (100, 1920));
    }

    #[test]
    fn tiff_preview_and_orientation() {
        let j = fake_jpeg(800, 600, 0xC0);
        let mut d = b"II*\0\x08\0\0\0".to_vec();
        let entry = |t: u16, k: u16, v: u32| {
            let mut e = t.to_le_bytes().to_vec();
            e.extend(k.to_le_bytes());
            e.extend(1u32.to_le_bytes());
            e.extend(v.to_le_bytes());
            e
        };
        let at = 8 + 2 + 3 * 12 + 4;
        d.extend(3u16.to_le_bytes());
        d.extend(entry(0x112, 3, 6));
        d.extend(entry(0x201, 4, at));
        d.extend(entry(0x202, 4, j.len() as u32));
        d.extend([0; 4]);
        d.extend(&j);
        let e = embedded(&d[..]);
        assert_eq!(e.orientation, 6);
        assert_eq!(e.best(400).map(|j| j.w), Some(800));
        assert_eq!(e.best(4000).map(|j| j.w), Some(800));
    }

    #[test]
    fn preview_inside_jpeg() {
        let small = fake_jpeg(1616, 1080, 0xC0);
        // Segment body: "MPF\0", TIFF header, one entry 0xB002 and two records.
        let mut m = b"MPF\0II*\0\x08\0\0\0\x01\0".to_vec();
        m.extend(0xB002u16.to_le_bytes());
        m.extend(7u16.to_le_bytes());
        m.extend(32u32.to_le_bytes());
        m.extend(26u32.to_le_bytes());
        m.extend([0; 4]);
        m.extend([0; 16]);
        let head = 2 + 4 + m.len() + 16;
        let big = &fake_jpeg(6000, 4000, 0xC0)[2..];
        let off = head + big.len() - 10;
        for v in [0x01_0002u32, small.len() as u32, off as u32, 0] {
            m.extend(v.to_le_bytes());
        }
        let mut d = vec![0xFF, 0xD8, 0xFF, 0xE2];
        d.extend((m.len() as u16 + 2).to_be_bytes());
        d.extend(&m);
        d.extend(big);
        d.extend(&small);
        let e = embedded(&d[..]);
        assert_eq!(e.sensor, [6000, 4000]);
        assert_eq!(e.jpegs.len(), 1);
        assert_eq!((e.jpegs[0].w, e.jpegs[0].h), (1616, 1080));
    }

    #[test]
    fn garbage_is_harmless() {
        for n in 0..200usize {
            let d: Vec<u8> = b"II*\0".iter().copied().chain((0..n).map(|i| (i * 37) as u8)).collect();
            embedded(&d[..]);
            let j: Vec<u8> = b"\xFF\xD8\xFF\xE2\0\x40MPF\0II*\0".iter().copied().chain((0..n).map(|i| (i * 37) as u8)).collect();
            embedded(&j[..]);
        }
    }
}
