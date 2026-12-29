//! XMP settings stored directly in the photo: JPEG, TIFF, DNG and PNG.
//! Writing changes only the place with the data, the image itself is copied byte for byte.

use crate::raw::Bytes;
use crate::xmp::Doc;

const MAIN: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const MORE: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const EXIF: &[u8] = b"Exif\0\0";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_KEY: &[u8] = b"XML:com.adobe.xmp\0\0\0\0\0";
/// No more fits into one JPEG segment.
const ROOM: usize = 65_000;
const LIMIT: usize = 64 << 20;

#[derive(Default, Debug)]
pub struct Found {
    pub doc: Option<Doc>,
    /// The file has something, but it cannot be read; then it must not be written to.
    pub broken: bool,
    /// Orientation the system will apply when reading the image.
    pub orientation: Option<u16>,
}

impl Found {
    /// The system rotates PNG by XMP, not JPEG and TIFF.
    fn turned(mut self) -> Self {
        let own = || self.doc.as_ref()?.get(crate::xmp::TIFF, "Orientation")?.parse().ok();
        self.orientation = self.orientation.or_else(own).filter(|o| (1..=8).contains(o));
        self
    }
}

pub fn holds(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "jpe" | "jfif" | "tif" | "tiff" | "dng" | "png")
}

fn starts<B: Bytes + ?Sized>(d: &B, at: usize, what: &[u8]) -> bool {
    d.get(at, what.len()).is_some_and(|b| *b == *what)
}

/// JPEG segments before the image: marker, start and total length. The second value is the image start.
fn segments<B: Bytes + ?Sized>(d: &B) -> Option<(Vec<(u8, usize, usize)>, usize)> {
    if !starts(d, 0, &[0xFF, 0xD8]) {
        return None;
    }
    let mut out = Vec::new();
    let mut p = 2;
    for _ in 0..2000 {
        let h = d.get(p, 4)?;
        if h[0] != 0xFF {
            return None;
        }
        match h[1] {
            0xFF => p += 1,
            0xDA => return Some((out, p)),
            0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7 => return None,
            m => {
                let len = 2 + u16::from_be_bytes([h[2], h[3]]) as usize;
                if len < 4 {
                    return None;
                }
                out.push((m, p, len));
                p += len;
            }
        }
    }
    None
}

struct Tiff<'a, B: ?Sized> {
    d: &'a B,
    base: usize,
    le: bool,
}

impl<'a, B: Bytes + ?Sized> Tiff<'a, B> {
    fn new(d: &'a B, base: usize) -> Option<Self> {
        let le = match d.get(base, 4)?.as_ref() {
            [b'I', b'I', 42, 0] => true,
            [b'M', b'M', 0, 42] => false,
            _ => return None,
        };
        Some(Self { d, base, le })
    }
    fn u16(&self, p: usize) -> Option<u16> {
        let b = self.d.get(self.base.checked_add(p)?, 2)?.as_ref().try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }
    fn u32(&self, p: usize) -> Option<u32> {
        let b = self.d.get(self.base.checked_add(p)?, 4)?.as_ref().try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }
    /// Position of an entry in the first directory.
    fn entry(&self, tag: u16) -> Option<usize> {
        let ifd = self.u32(4)? as usize;
        (0..self.u16(ifd)?.min(1000) as usize).map(|i| ifd + 2 + i * 12).find(|e| self.u16(*e) == Some(tag))
    }
    fn orientation(&self) -> Option<u16> {
        self.u16(self.entry(0x0112)? + 8).filter(|o| (1..=8).contains(o))
    }
    fn bytes16(&self, v: u16) -> [u8; 2] {
        if self.le { v.to_le_bytes() } else { v.to_be_bytes() }
    }
    fn bytes32(&self, v: u32) -> [u8; 4] {
        if self.le { v.to_le_bytes() } else { v.to_be_bytes() }
    }
}

fn read(b: &[u8], out: &mut Found) {
    if b.iter().all(|c| *c == 0 || c.is_ascii_whitespace()) {
        return;
    }
    out.doc = Doc::from_bytes(b);
    out.broken = out.doc.is_none();
}

/// Reads only the beginning of the file; `None` means reading failed or the type does not match.
pub fn find<B: Bytes + ?Sized>(d: &B) -> Option<Found> {
    let mut out = Found::default();
    if starts(d, 0, &[0xFF, 0xD8]) {
        let (parts, _) = segments(d)?;
        let mut more: Vec<(usize, Vec<u8>)> = Vec::new();
        for (m, at, len) in parts.into_iter().filter(|p| p.0 == 0xE1) {
            let _ = m;
            if starts(d, at + 4, EXIF) {
                out.orientation = out.orientation.or(Tiff::new(d, at + 4 + EXIF.len()).and_then(|t| t.orientation()));
            } else if out.doc.is_none() && starts(d, at + 4, MAIN) {
                let from = at + 4 + MAIN.len();
                read(&d.get(from, at + len - from)?, &mut out);
            } else if starts(d, at + 4, MORE) {
                let from = at + 4 + MORE.len() + 32;
                let b = d.get(from, (at + len).checked_sub(from)?)?;
                if b.len() > 8 {
                    let off = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize;
                    more.push((off, b[8..].to_vec()));
                }
            }
        }
        if !more.is_empty() {
            more.sort_by_key(|m| m.0);
            let mut all = Vec::new();
            for (off, b) in more {
                if off == all.len() {
                    all.extend(b);
                }
            }
            match (Doc::from_bytes(&all), &mut out.doc) {
                (Some(x), Some(d)) => d.absorb(&x),
                _ => out.broken = true,
            }
        }
        return Some(out);
    }
    if starts(d, 0, PNG) {
        let mut p = PNG.len();
        for _ in 0..10_000 {
            let h = d.get(p, 8)?;
            let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
            match &h[4..8] {
                b"iTXt" if starts(d, p + 8, b"XML:com.adobe.xmp\0") => {
                    let b = d.get(p + 8, len)?;
                    match b.strip_prefix(PNG_KEY) {
                        Some(t) => read(t, &mut out),
                        None => out.broken = true,
                    }
                    return Some(out.turned());
                }
                b"IEND" => return Some(out),
                // The data is usually before the image; the whole file is not read just to look for it after.
                b"IDAT" if p > 1 << 20 => return Some(out),
                _ => p = p.checked_add(len)?.checked_add(12)?,
            }
        }
        return None;
    }
    let t = Tiff::new(d, 0)?;
    out.orientation = t.orientation();
    if let Some(e) = t.entry(700) {
        let n = t.u32(e + 4)? as usize;
        if n > 4 && n < LIMIT {
            read(&d.get(t.u32(e + 8)? as usize, n)?, &mut out);
        }
    }
    Some(out)
}

fn packet(doc: &Doc) -> Vec<u8> {
    let mut out = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n".to_owned();
    out += &doc.text();
    // Free space so that the next small change fits without moving anything.
    for _ in 0..20 {
        out += &" ".repeat(99);
        out.push('\n');
    }
    out += "<?xpacket end=\"w\"?>";
    out.into_bytes()
}

fn crc(b: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for x in b {
        c ^= *x as u32;
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn md5(b: &[u8]) -> String {
    unsafe extern "C" {
        fn CC_MD5(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
    }
    let mut out = [0u8; 16];
    // SAFETY: the output is exactly 16 bytes, the length matches the data.
    unsafe { CC_MD5(b.as_ptr(), b.len() as u32, out.as_mut_ptr()) };
    out.iter().map(|x| format!("{x:02X}")).collect()
}

/// New file content with the settings `doc`; `orientation` also changes the rotation tag in EXIF.
/// Also returns whether the rotation could be written to EXIF.
pub fn put(d: &[u8], doc: &Doc, orientation: Option<u16>) -> Option<(Vec<u8>, bool)> {
    if d.starts_with(&[0xFF, 0xD8]) {
        jpeg(d, doc, orientation)
    } else if d.starts_with(PNG) {
        Some((png(d, doc)?, false))
    } else {
        tiff(d, doc, orientation)
    }
}

fn turn(d: &mut [u8], base: usize, o: u16) -> bool {
    let found = Tiff::new(&*d, base).and_then(|t| Some((base + t.entry(0x0112)? + 8, t.bytes16(o))));
    let Some((at, v)) = found else { return false };
    d[at..at + 2].copy_from_slice(&v);
    true
}

fn jpeg(d: &[u8], doc: &Doc, orientation: Option<u16>) -> Option<(Vec<u8>, bool)> {
    let (parts, image) = segments(d)?;
    let mut doc = doc.clone();
    doc.remove("http://ns.adobe.com/xmp/note/", "HasExtendedXMP");
    let mut fresh = Vec::new();
    let mut segment = |body: &[&[u8]]| {
        let len: usize = body.iter().map(|b| b.len()).sum::<usize>() + 2;
        fresh.extend([0xFF, 0xE1]);
        fresh.extend((len as u16).to_be_bytes());
        body.iter().for_each(|b| fresh.extend(*b));
    };
    if packet(&doc).len() + MAIN.len() > ROOM {
        // Painted masks tend to be long; by Adobe's rules they continue in further segments.
        let more = doc.split(ROOM - 6000)?.text().into_bytes();
        let id = md5(&more);
        doc.set("http://ns.adobe.com/xmp/note/", "HasExtendedXMP", &id);
        segment(&[MAIN, &packet(&doc)]);
        for (n, b) in more.chunks(ROOM - 100).enumerate() {
            let (all, off) = ((more.len() as u32).to_be_bytes(), ((n * (ROOM - 100)) as u32).to_be_bytes());
            segment(&[MORE, id.as_bytes(), &all, &off, b]);
        }
    } else {
        segment(&[MAIN, &packet(&doc)]);
    }
    let ours = |at: usize| starts(d, at + 4, MAIN) || starts(d, at + 4, MORE);
    let is_exif = |p: &(u8, usize, usize)| p.0 == 0xE1 && starts(d, p.1 + 4, EXIF);
    // Place: right after EXIF, otherwise after the leading JFIF marker, otherwise at the start.
    let after = parts.iter().find(|p| is_exif(p)).or_else(|| parts.first().filter(|p| p.0 == 0xE0)).map(|p| p.1);
    let mut out = Vec::with_capacity(d.len() + fresh.len());
    out.extend([0xFF, 0xD8]);
    if after.is_none() {
        out.extend(&fresh);
    }
    let (mut turned, mut multi) = (false, None);
    for p in &parts {
        let (m, at, len) = *p;
        if m == 0xE1 && ours(at) {
            continue;
        }
        let to = out.len();
        out.extend(&d[at..at + len]);
        if is_exif(p)
            && let Some(o) = orientation
        {
            turned |= turn(&mut out, to + 4 + EXIF.len(), o);
        }
        if m == 0xE2 && starts(d, at + 4, b"MPF\0") {
            multi = Some((to + 8, to as i64 - at as i64));
        }
        if after == Some(at) {
            out.extend(&fresh);
        }
    }
    let moved = out.len() as i64 - image as i64;
    out.extend(&d[image..]);
    if let Some((base, shift)) = multi {
        shift_multi(&mut out, base, moved - shift, moved)?;
    }
    (out[out.len() - (d.len() - image)..] == d[image..]).then_some((out, turned))
}

/// A second picture in the same file (large preview, HDR map) has moved, its address is fixed.
fn shift_multi(d: &mut [u8], base: usize, by: i64, first: i64) -> Option<()> {
    let mut change = Vec::new();
    {
        // The header is the same as in TIFF.
        let t = Tiff::new(&*d, base)?;
        let Some(e) = t.entry(0xB002) else { return Some(()) };
        let (n, at) = (t.u32(e + 4)? as usize / 16, t.u32(e + 8)? as usize);
        for i in 0..n.min(64) {
            let (len, off) = (at + i * 16 + 4, at + i * 16 + 8);
            if t.u32(off)? == 0 {
                change.push((base + len, t.bytes32((t.u32(len)? as i64 + first) as u32)));
            } else {
                change.push((base + off, t.bytes32((t.u32(off)? as i64 + by) as u32)));
            }
        }
    }
    for (at, v) in change {
        d.get_mut(at..at + 4)?.copy_from_slice(&v);
    }
    Some(())
}

fn png(d: &[u8], doc: &Doc) -> Option<Vec<u8>> {
    let mut out = PNG.to_vec();
    let mut p = PNG.len();
    while p < d.len() {
        let len = u32::from_be_bytes(d.get(p..p + 4)?.try_into().ok()?) as usize;
        let all = d.get(p..p.checked_add(len)?.checked_add(12)?)?;
        let kind = &all[4..8];
        if !(kind == b"iTXt" && all[8..].starts_with(b"XML:com.adobe.xmp\0")) {
            out.extend(all);
        }
        if kind == b"IHDR" {
            let mut body = b"iTXt".to_vec();
            body.extend(PNG_KEY);
            body.extend(packet(doc));
            out.extend(((body.len() - 4) as u32).to_be_bytes());
            let sum = crc(&body);
            out.extend(body);
            out.extend(sum.to_be_bytes());
        }
        p += all.len();
    }
    Some(out)
}

fn tiff(d: &[u8], doc: &Doc, orientation: Option<u16>) -> Option<(Vec<u8>, bool)> {
    let mut out = d.to_vec();
    let turned = orientation.is_some_and(|o| turn(&mut out, 0, o));
    let new = packet(doc);
    let t = Tiff::new(d, 0)?;
    if let Some(e) = t.entry(700) {
        let (n, at) = (t.u32(e + 4)? as usize, t.u32(e + 8)? as usize);
        if n > 4 && new.len() <= n {
            let place = out.get_mut(at..at + n)?;
            place.fill(b' ');
            place[..new.len()].copy_from_slice(&new);
            return Some((out, turned));
        }
    }
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let at = u32::try_from(out.len()).ok()?;
    out.extend(&new);
    let entry = |t: &Tiff<[u8]>| {
        let mut e = t.bytes16(700).to_vec();
        e.extend(t.bytes16(1));
        e.extend(t.bytes32(new.len() as u32));
        e.extend(t.bytes32(at));
        e
    };
    if let Some(e) = t.entry(700) {
        out[e..e + 12].copy_from_slice(&entry(&t));
        return Some((out, turned));
    }
    // The directory is written again at the end, now with the new entry in its right place.
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let ifd = t.u32(4)? as usize;
    let n = t.u16(ifd)? as usize;
    let list = u32::try_from(out.len()).ok()?;
    let mut items: Vec<(u16, Vec<u8>)> = Vec::new();
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        items.push((t.u16(e)?, out.get(e..e + 12)?.to_vec()));
    }
    let next = d.get(ifd + 2 + n * 12..ifd + 6 + n * 12)?.to_vec();
    items.push((700, entry(&t)));
    items.sort_by_key(|i| i.0);
    out.extend(t.bytes16(items.len() as u16));
    items.iter().for_each(|i| out.extend(&i.1));
    out.extend(next);
    out[4..8].copy_from_slice(&t.bytes32(list));
    u32::try_from(out.len()).ok()?;
    Some((out, turned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::Source;
    use crate::xmp::{CRS, TIFF};

    fn doc(v: &str) -> Doc {
        let mut d = Doc::blank();
        d.set(CRS, "Exposure2012", v);
        d
    }

    fn check(d: &[u8], what: &str) {
        let before = Source::from_bytes(d, None).unwrap();
        let old = before.thumbnail(5000).unwrap().pixels(None).unwrap();
        let mut now = d.to_vec();
        // A shorter, a longer and a huge write one after another.
        for (i, n) in [4usize, 900, 200_000, 3].into_iter().enumerate() {
            let text = "1".repeat(n);
            let mut x = doc(&text);
            x.set(TIFF, "Make", "x");
            if n > 100_000 {
                x.remove(CRS, "Exposure2012");
                let li = crate::xmp::Node::new("rdf:li").saying(&text);
                x.set_node(crate::xmp::Node::new("crs:ToneCurve").holding([crate::xmp::Node::new("rdf:Seq").holding([li])]));
            }
            now = put(&now, &x, None).unwrap().0;
            let f = find(&now[..]).unwrap();
            assert!(!f.broken, "{what} {i}");
            let got = f.doc.unwrap();
            let same = if n > 100_000 {
                got.list(CRS, "ToneCurve") == Some(vec![text])
            } else {
                got.get(CRS, "Exposure2012") == Some(text)
            };
            assert!(same, "{what} {i}");
            let s = Source::from_bytes(&now, None).unwrap();
            let px = s.thumbnail(5000).unwrap().pixels(None).unwrap();
            assert!(px.size == old.size && px.px == old.px, "{what} {i}: the picture changed");
        }
        assert!(now.len() < d.len() + 420_000, "{what}: old data piles up");
    }

    #[test]
    fn every_format_keeps_its_picture() {
        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let jpg = std::fs::read(samples.join("Landscape 04.jpg")).unwrap();
        check(&jpg, "jpg");
        let img = image::RgbImage::from_fn(60, 40, |x, y| image::Rgb([x as u8 * 4, y as u8 * 6, 90]));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        check(&png.into_inner(), "png");
        for le in [true, false] {
            check(&small_tiff(le), "tif");
        }
    }

    /// The smallest valid TIFF: 4 × 2 pixels, three colors.
    fn small_tiff(le: bool) -> Vec<u8> {
        let b16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let b32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut d = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        let entries: [(u16, u16, u32, u32); 10] = [
            (0x100, 3, 1, 4), (0x101, 3, 1, 2), (0x102, 3, 3, 200), (0x103, 3, 1, 1), (0x106, 3, 1, 2),
            (0x111, 4, 1, 210), (0x112, 3, 1, 6), (0x115, 3, 1, 3), (0x116, 3, 1, 2), (0x117, 4, 1, 24),
        ];
        d.extend(b32(8));
        d.extend(b16(entries.len() as u16));
        for (tag, kind, n, v) in entries {
            d.extend(b16(tag));
            d.extend(b16(kind));
            d.extend(b32(n));
            if kind == 3 && n == 1 {
                d.extend(b16(v as u16));
                d.extend([0, 0]);
            } else {
                d.extend(b32(v));
            }
        }
        d.extend(b32(0));
        d.resize(200, 0);
        (0..3).for_each(|_| d.extend(b16(8)));
        d.resize(210, 0);
        d.extend((0..24u8).map(|i| i * 10));
        d
    }

    #[test]
    fn orientation_changes_in_place() {
        for le in [true, false] {
            let d = small_tiff(le);
            assert_eq!(find(&d[..]).unwrap().orientation, Some(6));
            let (out, ok) = put(&d, &doc("1"), Some(3)).unwrap();
            assert!(ok && find(&out[..]).unwrap().orientation == Some(3));
        }
        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let jpg = std::fs::read(samples.join("Landscape 04.jpg")).unwrap();
        let had = find(&jpg[..]).unwrap().orientation;
        let (out, ok) = put(&jpg, &doc("1"), Some(8)).unwrap();
        assert_eq!(ok, had.is_some());
        if ok {
            assert_eq!(find(&out[..]).unwrap().orientation, Some(8));
        }
    }

    #[test]
    fn system_turns_by_the_same_rule() {
        // TIFF without an orientation tag: an unknown tag 0x113 is in its place.
        let mut tif = small_tiff(true);
        let at = 10 + 6 * 12;
        assert_eq!(tif[at..at + 2], 0x112u16.to_le_bytes());
        tif[at..at + 2].copy_from_slice(&0x113u16.to_le_bytes());
        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let jpg = std::fs::read(samples.join("Landscape 04.jpg")).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(60, 40).write_to(&mut png, image::ImageFormat::Png).unwrap();
        for (what, d) in [("tif", tif), ("jpg", jpg), ("png", png.into_inner())] {
            let size = |b: &[u8]| Source::from_bytes(b, None).unwrap().thumbnail(5000).unwrap().size();
            let mut x = doc("1");
            x.set(TIFF, "Orientation", "6");
            let (out, _) = put(&d, &x, None).unwrap();
            let turned = size(&d) != size(&out);
            assert_eq!(turned, find(&out[..]).unwrap().orientation == Some(6), "{what}");
        }
    }

    #[test]
    fn second_picture_stays_reachable() {
        // JPEG with a second picture after the first, the address is relative to the MPF header.
        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let jpg = std::fs::read(samples.join("Landscape 04.jpg")).unwrap();
        for xmp_first in [false, true] {
            let mut mpf = b"MPF\0MM\0*".to_vec();
            mpf.extend(8u32.to_be_bytes());
            mpf.extend(1u16.to_be_bytes());
            mpf.extend(0xB002u16.to_be_bytes());
            mpf.extend(7u16.to_be_bytes());
            mpf.extend(32u32.to_be_bytes());
            mpf.extend(26u32.to_be_bytes());
            mpf.extend(0u32.to_be_bytes());
            let entry = mpf.len();
            mpf.extend([0; 32]);
            let mut d = jpg[..2].to_vec();
            let old = {
                let mut x = MAIN.to_vec();
                x.extend(packet(&doc("9")));
                let mut s = vec![0xFF, 0xE1];
                s.extend(((x.len() + 2) as u16).to_be_bytes());
                s.extend(x);
                s
            };
            if xmp_first {
                d.extend(&old);
            }
            let base = d.len() + 8;
            d.extend([0xFF, 0xE2]);
            d.extend(((mpf.len() + 2) as u16).to_be_bytes());
            d.extend(&mpf);
            if !xmp_first {
                d.extend(&old);
            }
            d.extend(&jpg[2..]);
            let second = d.len();
            d.extend(b"OTHER");
            let at = base - 4 + entry;
            d[at + 4..at + 8].copy_from_slice(&(second as u32).to_be_bytes());
            d[at + 24..at + 28].copy_from_slice(&((second - base) as u32).to_be_bytes());
            let (out, _) = put(&d, &doc(&"1".repeat(3000)), None).unwrap();
            let (parts, _) = segments(&out[..]).unwrap();
            let m = parts.iter().find(|p| p.0 == 0xE2).unwrap().1 + 8;
            let at = m - 4 + entry;
            let n = |p: usize| u32::from_be_bytes(out[p..p + 4].try_into().unwrap()) as usize;
            assert_eq!(&out[m + n(at + 24)..], b"OTHER");
            assert_eq!(n(at + 4), out.len() - 5);
        }
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [&b""[..], b"\xFF\xD8", b"\xFF\xD8\xFF\xE1\0\x01", b"II*\0\xFF\xFF\xFF\xFF", b"\x89PNG\r\n\x1a\n\xFF\xFF\xFF\xFFIHDR", b"abcdefgh"] {
            let _ = find(bad);
            if !bad.starts_with(PNG) {
                assert!(put(bad, &doc("1"), None).is_none(), "{bad:?}");
            }
        }
    }
}
