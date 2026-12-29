//! Where the camera focused, read from its own notes in the file. Based on PixelLoupe,
//! Copyright (c) 2026 Ted Lee, MIT License (package/licenses/PixelLoupe.txt). The names and the order of Nikon's
//! points come from the documentation of ExifTool.

use crate::raw::{Bytes, Reader, be32, jpeg_size, segments};

/// Center and size in fractions of the unturned photo; a size of zero is a place without a known size.
pub type Spot = [f32; 4];

pub fn read<B: Bytes + ?Sized>(d: &B) -> Vec<Spot> {
    find(d).unwrap_or_default()
}

fn find<B: Bytes + ?Sized>(d: &B) -> Option<Vec<Spot>> {
    let head = d.get(0, 16)?;
    let fuji = head.starts_with(b"FUJIFILMCCD-RAW");
    let jpeg = if fuji { Some(be32(d, 84)? as usize) } else { head.starts_with(&[0xFF, 0xD8]).then_some(0) };
    let base = match jpeg {
        Some(at) => exif(d, at)?,
        None => 0,
    };
    let f = File { r: Reader::new(d, base)? };
    let first = f.r.u32(4)? as usize;
    let text = |tag| {
        let e = f.entry(first, tag)?;
        Some(String::from_utf8_lossy(&f.bytes(e)?).trim_matches(['\0', ' ']).to_uppercase())
    };
    let more = f.r.u32(f.entry(first, 0x8769)? + 8)? as usize;
    let notes = f.entry(more, 0x927C)?;
    let at = f.r.u32(notes + 8)? as usize;
    let make = text(0x010F)?;
    let (size, spots) = match &make[..] {
        m if m.starts_with("SONY") => f.sony(at)?,
        m if m.starts_with("CANON") => f.canon(at)?,
        m if m.starts_with("NIKON") => f.nikon(at, &text(0x0110).unwrap_or_default())?,
        // Pixels of the photo in the header; another program may have changed those in a JPEG.
        m if m.starts_with("FUJIFILM") && fuji => f.fuji(at, more)?,
        _ => return None,
    };
    // Another program could have cropped or turned a JPEG and kept the camera's notes.
    if let (Some(0), Some([w, h])) = (jpeg, size) {
        let (jw, jh) = jpeg_size(d, 0)?;
        if (jw as f32 / jh as f32 / (w / h) - 1.0).abs() > 0.02 {
            return None;
        }
    }
    Some(spots)
}

/// Start of the EXIF block in a JPEG.
fn exif<B: Bytes + ?Sized>(d: &B, at: usize) -> Option<usize> {
    let mut found = None;
    segments(d, at, |m, body, len| {
        if m == 0xE1 && found.is_none() && len > 6 && d.get(body, 6).is_some_and(|b| *b == *b"Exif\0\0") {
            found = Some(body + 6);
        }
    });
    found
}

/// Size of the picture the places are given in, when it is known, and the places.
type Found = (Option<[f32; 2]>, Vec<Spot>);

struct File<'a, B: ?Sized> {
    r: Reader<'a, B>,
}

impl<'a, B: Bytes + ?Sized> File<'a, B> {
    /// Address of the entry with this tag.
    fn entry(&self, list: usize, tag: u16) -> Option<usize> {
        let n = self.r.u16(list)?.min(1000) as usize;
        (0..n).map(|i| list + 2 + i * 12).find(|e| self.r.u16(*e) == Some(tag))
    }

    fn bytes(&self, entry: usize) -> Option<Vec<u8>> {
        let size = match self.r.u16(entry + 2)? {
            3 | 8 => 2,
            4 | 9 | 13 => 4,
            _ => 1,
        };
        let n = (self.r.u32(entry + 4)? as usize).checked_mul(size).filter(|n| *n <= 1 << 16)?;
        let at = if n <= 4 { entry + 8 } else { self.r.u32(entry + 8)? as usize };
        Some(self.r.d.get(self.r.base.checked_add(at)?, n)?.into_owned())
    }

    /// The value as signed 16-bit numbers, whatever its type says.
    fn words(&self, entry: usize) -> Option<Vec<i32>> {
        Some(self.bytes(entry)?.as_chunks::<2>().0.iter().map(|b| self.word(*b) as i16 as i32).collect())
    }

    fn word(&self, b: [u8; 2]) -> u16 {
        if self.r.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
    }

    /// Width and height of the picture and a place in it.
    fn sony(&self, at: usize) -> Option<Found> {
        // Some models put a name of 12 bytes in front of the list.
        let named = self.r.d.get(self.r.base.checked_add(at)?, 4)?.as_ref() == *b"SONY";
        let list = at + if named { 12 } else { 0 };
        [0x2027, 0x204A].into_iter().find_map(|tag| {
            let v = self.r.values(self.entry(list, tag)?)?;
            let [w, h, x, y] = v[..] else { return None };
            // Zeros mean manual focus.
            let s = inside([w, h, x, y].map(|n| n as f32))?;
            Some((Some([w as f32, h as f32]), vec![[s[0], s[1], 0.0, 0.0]]))
        })
    }

    /// Boxes measured from the center of the photo with Y up, then one bit for each that was in focus.
    fn canon(&self, list: usize) -> Option<Found> {
        // How many points there are, their size in the photo and where the lists of widths, heights, X and Y begin.
        let (w, all, valid, size, lists) = if let Some(e) = self.entry(list, 0x26) {
            let w = self.words(e)?;
            let head = w.get(..8)?;
            // The mode 0 is manual focus.
            if head[1] == 0 {
                return None;
            }
            let (all, valid, size) = (head[2], head[3], [head[6], head[7]]);
            (w, all, valid, size, 4)
        } else {
            let w = self.words(self.entry(list, 0x12)?)?;
            let head = w.get(..8)?;
            let (all, valid, size) = (head[0], head[1], [head[4], head[5]]);
            (w, all, valid, size, 2)
        };
        let n = usize::try_from(all).ok().filter(|n| *n > 0)?;
        let bits = w.get(8 + lists * n..8 + lists * n + n.div_ceil(16))?;
        if size[0] <= 0 || size[1] <= 0 {
            return None;
        }
        let [pw, ph] = size.map(|s| s as f32);
        let spots = (0..n.min(valid.max(0) as usize)).filter(|i| bits[i / 16] >> (i % 16) & 1 == 1).map(|i| {
            let (bw, bh) = if lists == 4 { (w[8 + i], w[8 + n + i]) } else { (w[6], w[7]) };
            let (x, y) = (w[8 + (lists - 2) * n + i], w[8 + (lists - 1) * n + i]);
            [0.5 + x as f32 / pw, 0.5 - y as f32 / ph, bw.max(0) as f32 / pw, bh.max(0) as f32 / ph]
        });
        Some((Some([pw, ph]), spots.collect()))
    }

    /// "Nikon\0", a version and then a TIFF of its own.
    fn nikon(&self, at: usize, model: &str) -> Option<Found> {
        let at = self.r.base.checked_add(at)?;
        if self.r.d.get(at, 6)?.as_ref() != *b"Nikon\0" {
            return None;
        }
        let f = File { r: Reader::new(self.r.d, at + 10)? };
        let v = f.bytes(f.entry(f.r.u32(4)? as usize, 0xB7)?)?;
        match v.get(..8)? {
            // SLRs only name the main point of their grid.
            [b'0', b'1', _, last, _, _, grid, first] => {
                let n = if *last == b'1' { *v.get(0x44)? } else { *first };
                let [x, y] = grid_point(*grid, model, n as usize)?;
                Some((None, vec![[x, y, 0.0, 0.0]]))
            }
            [b'0', b'3', .., 1] => {
                let s: Vec<f32> = v.get(0x2A..0x36)?.as_chunks::<2>().0.iter().map(|b| f.word(*b) as f32).collect();
                let [x, y] = inside([s[0], s[1], s[2], s[3]])?;
                Some((Some([s[0], s[1]]), vec![[x, y, s[4] / s[0], s[5] / s[1]]]))
            }
            _ => None,
        }
    }

    /// "FUJIFILM" and the address of a list; addresses count from the start of the notes.
    fn fuji(&self, at: usize, exif: usize) -> Option<Found> {
        let at = self.r.base.checked_add(at)?;
        if self.r.d.get(at, 8)?.as_ref() != *b"FUJIFILM" {
            return None;
        }
        let f = File { r: Reader { d: self.r.d, base: at, le: true } };
        let list = f.r.u32(8)? as usize;
        let one = |f: &Self, list, tag| f.r.values(f.entry(list, tag)?)?.first().copied();
        // With manual focus the camera still writes the point that was chosen.
        if one(&f, list, 0x1021).is_some_and(|mode| mode != 0) {
            return None;
        }
        let size = [one(self, exif, 0xA002)? as f32, one(self, exif, 0xA003)? as f32];
        let v = f.r.values(f.entry(list, 0x1023)?)?;
        let [x, y] = v[..] else { return None };
        let [x, y] = inside([size[0], size[1], x as f32, y as f32])?;
        Some((Some(size), vec![[x, y, 0.0, 0.0]]))
    }
}

fn inside([w, h, x, y]: [f32; 4]) -> Option<[f32; 2]> {
    (w > 0.0 && h > 0.0 && (x > 0.0 || y > 0.0) && x <= w && y <= h).then(|| [x / w, y / h])
}

/// Place of a numbered point (from 1) of a Nikon SLR. The file does not say where the grid lies, so the distances
/// are approximate.
fn grid_point(grid: u8, model: &str, n: usize) -> Option<[f32; 2]> {
    // The same module covers more of a smaller sensor.
    let small = ["D300", "D300S", "D7100", "D7200", "D7500", "D500"].iter().any(|m| model.strip_prefix("NIKON ") == Some(m));
    let wide = if small { 1.5 } else { 1.0 };
    let i = n.checked_sub(1)?;
    // Row from the top, column, the middle ones, how much the shorter outer rows are moved in, distances.
    let (name, middle, moved, step) = match grid {
        1 => (
            "C6 B6 A5 D6 E5 C7 B7 A6 D7 E6 C5 B5 A4 D5 E4 C8 B8 A7 D8 E7 C9 B9 A8 D9 E8 C10 B10 A9 D10 E9 C11 B11 D11 \
             C4 B4 A3 D4 E3 C3 B3 A2 D3 E2 C2 B2 A1 D2 E1 C1 B1 D1",
            [2.0, 6.0], 1.0, [0.0325 * wide, 0.07 * wide],
        ),
        3 => (
            "C6 B6 A2 D6 E2 C7 B7 A3 D7 E3 C5 B5 A1 D5 E1 C8 B8 D8 C9 B9 D9 C10 B10 D10 C11 B11 D11 C4 B4 D4 C3 B3 D3 \
             C2 B2 D2 C1 B1 D1",
            [2.0, 6.0], 4.0, [0.06, 0.115],
        ),
        7 => {
            let column = *[9, 10, 11, 8, 7, 12, 13, 14, 15, 16, 17, 6, 5, 4, 3, 2, 1].get(i / 9)? as f32;
            let row = [4.0, 3.0, 2.0, 1.0, 0.0, 5.0, 6.0, 7.0, 8.0][i % 9];
            return Some([0.5 + (column - 9.0) * 0.0325 * wide, 0.5 + (row - 4.0) * 0.0575 * wide]);
        }
        _ => return None,
    };
    let name = name.split_whitespace().nth(i)?;
    let row = (name.as_bytes()[0] - b'A') as f32;
    let column = name[1..].parse::<f32>().ok()? + if row == 0.0 || row == 4.0 { moved } else { 0.0 };
    Some([0.5 + (column - middle[1]) * step[0], 0.5 + (row - middle[0]) * step[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t: u16, k: u16, n: usize, v: usize) -> Vec<u8> {
        [&t.to_le_bytes()[..], &k.to_le_bytes(), &(n as u32).to_le_bytes(), &(v as u32).to_le_bytes()].concat()
    }

    fn words(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| (*v as i16).to_le_bytes()).collect()
    }

    /// A list with a single entry whose value comes right after it. `from` is the address of the list.
    fn single(tag: u16, kind: u16, n: usize, from: usize, value: &[u8]) -> Vec<u8> {
        [&1u16.to_le_bytes()[..], &entry(tag, kind, n, from + 18), &[0; 4], value].concat()
    }

    /// The maker's notes begin at 200.
    fn file(make: &str, model: &str, notes: &[u8]) -> Vec<u8> {
        let mut d = b"II*\0\x08\0\0\0\x03\0".to_vec();
        d.extend(entry(0x010F, 2, make.len(), 130));
        d.extend(entry(0x0110, 2, model.len(), 150));
        d.extend(entry(0x8769, 4, 1, 60));
        d.resize(60, 0);
        d.extend(3u16.to_le_bytes());
        d.extend(entry(0xA002, 4, 1, 4000));
        d.extend(entry(0xA003, 4, 1, 3000));
        d.extend(entry(0x927C, 7, notes.len(), 200));
        d.resize(130, 0);
        d.extend(make.as_bytes());
        d.resize(150, 0);
        d.extend(model.as_bytes());
        d.resize(200, 0);
        d.extend(notes);
        d
    }

    fn jpeg(tiff: &[u8], w: u16, h: u16) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
        j.extend((tiff.len() as u16 + 8).to_be_bytes());
        j.extend(b"Exif\0\0");
        j.extend(tiff);
        j.extend([0xFF, 0xC0, 0, 17, 8]);
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.extend([3; 12]);
        j
    }

    fn sony(named: bool, v: [i32; 4]) -> Vec<u8> {
        let (name, from) = if named { (&b"SONY DSC \0\0\0"[..], 212) } else { (&b""[..], 200) };
        file("SONY\0", "", &[name, &single(0x2027, 3, 4, from, &words(&v))].concat())
    }

    /// Places in your own photos: FOCUS=<folder> cargo test --release focus::tests::real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_photos() {
        for f in std::fs::read_dir(std::env::var("FOCUS").unwrap()).unwrap().flatten() {
            let t = std::time::Instant::now();
            if let Some(r) = crate::disk::Reader::open(&f.path(), crate::disk::HEAD_META) {
                println!("{:?} {:?} {:?}", f.file_name(), read(&r), t.elapsed());
            }
        }
    }

    #[test]
    fn sony_notes() {
        for named in [true, false] {
            assert_eq!(read(&sony(named, [8000, 5000, 6000, 1000])[..]), [[0.75, 0.2, 0.0, 0.0]]);
        }
        assert!(read(&sony(true, [8000, 5000, 0, 0])[..]).is_empty());
        let other = file("Leica\0", "", &single(0x2027, 3, 4, 200, &words(&[8000, 5000, 6000, 1000])));
        assert!(read(&other[..]).is_empty());
    }

    #[test]
    fn jpeg_only_when_it_was_not_cropped() {
        let d = sony(true, [6000, 4000, 3000, 1000]);
        assert_eq!(read(&jpeg(&d, 6000, 4000)[..]), [[0.5, 0.25, 0.0, 0.0]]);
        assert!(read(&jpeg(&d, 4000, 4000)[..]).is_empty());
        assert!(read(&jpeg(&d, 4000, 6000)[..]).is_empty());
    }

    #[test]
    fn canon_notes() {
        // Two points, only the second one is in focus.
        let v = [0, 2, 2, 2, 6000, 4000, 6000, 4000, 60, 60, 40, 40, -600, 1500, 0, 1000, 0b10];
        let new = file("Canon\0", "", &single(0x26, 3, v.len(), 200, &words(&v)));
        assert_eq!(read(&new[..]), [[0.75, 0.25, 0.01, 0.01]]);
        let v = [2, 2, 6000, 4000, 6000, 4000, 60, 40, -600, 1500, 0, 1000, 0b10];
        let old = file("Canon\0", "", &single(0x12, 3, v.len(), 200, &words(&v)));
        assert_eq!(read(&old[..]), [[0.75, 0.25, 0.01, 0.01]]);
    }

    #[test]
    fn nikon_notes() {
        let make = |info: &[u8], model: &str| {
            let inner = [&b"II*\0\x08\0\0\0"[..], &single(0xB7, 7, info.len(), 8, info)].concat();
            file("NIKON CORPORATION\0", model, &[&b"Nikon\0\x02\x11\0\0"[..], &inner].concat())
        };
        let mut info = b"0300\0\0\0\x01".to_vec();
        info.resize(0x2A, 0);
        info.extend(words(&[6000, 4000, 1500, 3000, 600, 200]));
        assert_eq!(read(&make(&info, "NIKON Z 6\0")[..]), [[0.25, 0.75, 0.1, 0.05]]);
        // The point number 1 is the middle one in all grids.
        for grid in [1, 3, 7] {
            assert_eq!(read(&make(&[b'0', b'1', b'0', b'0', 0, 0, grid, 1], "NIKON D750\0")[..]), [[0.5, 0.5, 0.0, 0.0]]);
        }
        assert!(read(&make(b"0100\0\0\x01\0", "NIKON D750\0")[..]).is_empty());
        for (grid, count) in [(1, 51), (3, 39), (7, 153)] {
            let all: Vec<_> = (1..=count + 1).filter_map(|n| grid_point(grid, "", n)).collect();
            assert_eq!(all.len(), count);
            assert!(all.iter().all(|p| p.iter().all(|v| (0.0..1.0).contains(v))));
            assert!((0..count).all(|i| !all[..i].contains(&all[i])));
        }
    }

    #[test]
    fn fuji_notes() {
        let make = |mode: usize| {
            let mut n = b"FUJIFILM\x0C\0\0\0\x02\0".to_vec();
            n.extend(entry(0x1021, 3, 1, mode));
            n.extend(entry(0x1023, 3, 2, 750 << 16 | 1000));
            let j = jpeg(&file("FUJIFILM\0", "", &n), 1920, 1440);
            let mut d = b"FUJIFILMCCD-RAW\0".to_vec();
            d.resize(84, 0);
            d.extend(100u32.to_be_bytes());
            d.extend((j.len() as u32).to_be_bytes());
            d.resize(100, 0);
            d.extend(j);
            d
        };
        assert_eq!(read(&make(0)[..]), [[0.25, 0.25, 0.0, 0.0]]);
        assert!(read(&make(1)[..]).is_empty());
    }

    #[test]
    fn garbage_is_harmless() {
        let v = [0, 2, 2, 2, 6000, 4000, 6000, 4000, 60, 60, 40, 40, -600, 1500, 0, 1000, 0b10];
        for d in [sony(true, [8000, 5000, 6000, 1000]), file("Canon\0", "", &single(0x26, 3, v.len(), 200, &words(&v)))] {
            for i in 0..d.len() {
                read(&d[..i]);
                for b in [0, 0x7F, 0xFF] {
                    let mut bad = d.clone();
                    bad[i] = b;
                    read(&bad[..]);
                }
            }
        }
    }
}
