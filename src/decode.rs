//! Decides what to show a picture from as quickly as possible.

use crate::disk::{self, Reader};
use crate::mac::{self, Info, Pixels, Raw, Source};
use crate::raw::{self, Embedded, Jpeg};
use crate::scan::Item;
use crate::settings;
use crate::thumbs::{CACHE_QUALITY, LARGE_PX, THUMB_PX};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const RAW: &[&str] = &[
    "raf", "arw", "sr2", "srf", "cr2", "cr3", "crw", "nef", "nrw", "dng", "orf", "rw2", "raw", "rwl",
    "pef", "srw", "3fr", "fff", "iiq", "erf", "mrw", "mef", "mos", "kdc", "dcr", "x3f", "nefx",
    "axr",
];

const IMAGE: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "heic", "heif", "hif", "avif", "tif", "tiff", "gif", "webp",
    "bmp", "psd", "jp2", "jxl", "ico", "icns", "exr", "hdr", "tga", "ppm", "pgm", "mpo", "dds",
    "sgi", "rgb", "pic",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Raw,
    Video,
}

/// What macOS can play.
pub const VIDEO: &[&str] = &["mp4", "mov", "m4v"];

pub fn kind_of(ext: &str) -> Option<Kind> {
    if IMAGE.contains(&ext) {
        Some(Kind::Image)
    } else if RAW.contains(&ext) {
        Some(Kind::Raw)
    } else if VIDEO.contains(&ext) {
        Some(Kind::Video)
    } else {
        None
    }
}

/// Data that has to be read from inside the file.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Meta {
    pub taken: Option<String>,
    pub size: [u32; 2],
    /// Camera, lens and place; `None` when nobody has looked for them yet.
    pub more: Option<Arc<raw::More>>,
}

pub struct Decoded {
    pub px: Pixels,
    /// Actual dimensions of the photo, already rotated.
    pub full: [u32; 2],
    /// The preview from the RAW file is smaller than needed; developing the whole RAW is worth it.
    pub soft: bool,
    /// Date and dimensions, if they were read along with the picture.
    pub meta: Option<Meta>,
    /// Orientation stored in the file, by which the pixels are already rotated; 0 is unknown.
    pub turn: u16,
    /// The picture comes from the camera's own preview, so it already has its colors.
    pub own: bool,
}

/// A camera-embedded preview up to this size is stored as is.
const KEEP_BYTES: usize = 3 << 20;
/// One as small as a thumbnail is stored whenever it is read.
const LIGHT_BYTES: usize = 100 << 10;

/// Where previews are saved.
#[derive(Clone, Copy)]
pub struct Cache<'a> {
    pub dir: &'a Path,
    pub keep: Keep,
}

/// How much is saved of a photo from the network.
#[derive(Clone, Copy, PartialEq)]
pub enum Keep {
    /// The large preview: the photo is open or next to the open one.
    Whole,
    /// A thumbnail as large as the list shows it.
    Shown,
    /// Only a small thumbnail, the photo is just being gone through.
    Small,
}

/// Saves a picture and once in a while makes sure that there are not too many.
fn keep(file: &Path, write: impl FnOnce(&Path) -> bool) {
    disk::write_safely(file, write);
    if let (Ok(m), Some(dir)) = (file.metadata(), file.parent()) {
        crate::thumbs::added(dir, m.len());
    }
}

fn has_header(i: &Item) -> bool {
    i.kind == Kind::Raw || matches!(i.ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif" | "mpo")
}

/// Preview of a network photo that is already on this computer; does not touch the network at all.
pub fn saved(i: &Item, max_px: u32, cache: Option<&Path>) -> Option<Decoded> {
    let c = cache.filter(|_| i.remote)?;
    stored(c, i, max_px).or_else(|| Some(for_twin(stored(c, i.twin.as_ref()?, max_px)?, max_px)))
}

/// A RAW preview shown for a JPG: the data belongs to another file and the sharp version is still to come.
fn for_twin(d: Decoded, max_px: u32) -> Decoded {
    let long = d.px.size[0].max(d.px.size[1]) as f32;
    Decoded { meta: None, soft: d.soft || long < max_px as f32 * 0.7, ..d }
}

/// Can the photo be shown without reading the whole file?
pub fn cheap(i: &Item) -> bool {
    i.kind == Kind::Raw || i.twin.is_some()
}

/// At least a tiny preview for the price of a single short network read.
pub fn small(i: &Item, max_px: u32, cache: Option<Cache>, go: &dyn Fn() -> bool) -> Option<Decoded> {
    let dir = cache.map(|c| c.dir);
    if let Some(d) = saved(i, max_px, dir) {
        return Some(d);
    }
    if cheap(i) || !has_header(i) {
        return quick(i, max_px, cache, go);
    }
    if let Some(b) = dir.and_then(|c| std::fs::read(tiny_file(c, i)).ok()) {
        let (e, j) = stored_header(&b)?;
        return tiny(&e, j, &b[HEADER..]);
    }
    let r = Reader::open(&i.path, disk::HEAD_META)?;
    let e = raw::embedded(&r);
    if e.best(320).is_some() {
        return built_in(i, i, max_px, cache);
    }
    let made = e.jpegs.iter().max_by_key(|j| j.w).and_then(|j| {
        let data = r.take(j.off, j.len)?;
        if let Some(c) = dir {
            store(&tiny_file(c, i), &e, *j, &data);
        }
        tiny(&e, *j, &data)
    });
    made.or_else(|| quick(i, max_px, cache, go))
}

fn tiny_file(dir: &Path, i: &Item) -> PathBuf {
    dir.join(format!("{:016x}-d.preview", i.id))
}

/// The EXIF preview has a fixed 4 : 3 aspect ratio; the black bars around the photo are cut off.
fn tiny(e: &Embedded, j: Jpeg, data: &[u8]) -> Option<Decoded> {
    let px = Source::from_bytes(data, None)?.thumbnail(j.w.max(j.h))?.pixels(None)?;
    let [w, h] = px.size;
    let [sw, sh] = e.sensor.map(|v| v.max(1) as usize);
    let (cw, ch) = if w * sh > h * sw { ((h * sw / sh).max(1), h) } else { (w, (w * sh / sw).max(1)) };
    let (x, y) = ((w - cw) / 2, (h - ch) / 2);
    let rows = (y..y + ch).flat_map(|r| px.px[r * w + x..r * w + x + cw].iter().copied()).collect();
    let px = Pixels { size: [cw, ch], px: rows }.oriented(e.orientation);
    let meta = Some(Meta { taken: e.taken.clone(), size: e.full(), more: None });
    Some(Decoded { px, full: e.full(), soft: true, meta, turn: e.orientation.max(1), own: true })
}

/// Quick display: the embedded preview, otherwise the system's downscale.
pub fn quick(i: &Item, max_px: u32, cache: Option<Cache>, go: &dyn Fn() -> bool) -> Option<Decoded> {
    // Lightroom embeds a preview into an edited DNG that already has the edits; they would be applied twice.
    let own = i.ext == "dng" && settings::of(i).look != Default::default();
    if has_header(i) && !own {
        if let Some(d) = saved(i, max_px, cache.map(|c| c.dir)) {
            return Some(d);
        }
        if let Some(d) = i.twin.as_ref().and_then(|t| built_in(t, i, max_px, cache)) {
            return Some(for_twin(d, max_px));
        }
        if let Some(d) = built_in(i, i, max_px, cache) {
            return Some(d);
        }
    }
    system(i, max_px, cache.map(|c| c.dir), go)
}

/// Does the developed RAW have the sides the file says? If not, it is cropped or rotated differently.
fn same_shape([w, h]: [usize; 2], full: [u32; 2]) -> bool {
    let (a, b) = (w as f64 / h as f64, full[0] as f64 / full[1].max(1) as f64);
    full[0] > 0 && (a / b - 1.0).abs() < 0.005
}

/// A picture made by the system from the full data; a RAW really gets developed here.
pub fn system(i: &Item, max_px: u32, cache: Option<&Path>, go: &dyn Fn() -> bool) -> Option<Decoded> {
    if i.kind == Kind::Video {
        return film(i, max_px, cache);
    }
    let bytes = if i.remote { Some(disk::whole(i.id, &i.path, go)?) } else { None };
    let open = || match &bytes {
        Some(b) => Source::from_bytes(b, (i.kind == Kind::Raw).then_some(i.ext.as_str())),
        None => Source::from_path(&i.path),
    };
    // Thumbnails for the grid are also saved to disk, so they stay with the simpler way.
    let grid = cache.filter(|_| max_px <= LARGE_PX);
    let fast = if i.kind == Kind::Raw && grid.is_none() {
        let raw = bytes.as_ref().map_or(Raw::File(&i.path), |b| Raw::Bytes(b, &i.ext));
        mac::develop(raw, max_px)
            .and_then(|px| Some((px, open()?.info())))
            .filter(|(px, info)| same_shape(px.size, info.size))
    } else {
        None
    };
    let (px, info) = match fast {
        Some(done) => done,
        None => {
            // The image goes first: once the data has been read, the system rotates by XMP too.
            let src = open()?;
            let pic = src.thumbnail(max_px)?;
            if let Some(c) = grid.filter(|_| !pic.has_alpha()) {
                keep(&thumb_file(c, i, max_px), |f| pic.save_jpeg(f, CACHE_QUALITY, 1));
            }
            (pic.pixels(None)?, src.info())
        }
    };
    let mut full = info.size;
    let mut turn = info.orientation.clamp(1, 8);
    if turn > 1 && i.kind == Kind::Image && crate::embed::holds(&i.ext) {
        // The system also reports the orientation from XMP, but rotates the image only by EXIF.
        let real = settings::facts(i, false).orientation;
        if (real >= 5) != (turn >= 5) {
            full = [full[1], full[0]];
        }
        turn = real;
    }
    if full[0] == 0 {
        full = [px.size[0] as u32, px.size[1] as u32];
    }
    Some(Decoded { px, full, soft: false, meta: None, turn, own: false })
}

/// A video is shown by a picture that already exists; without one it is only a dark area with the play mark.
fn film(i: &Item, max_px: u32, cache: Option<&Path>) -> Option<Decoded> {
    let (m, cover) = crate::movie::with_cover(&i.path);
    let made = cache.and_then(|c| {
        // Saved by an older version, which still made them.
        [LARGE_PX, THUMB_PX].iter().find_map(|n| Source::from_path(&thumb_file(c, i, *n))?.thumbnail(max_px)?.pixels(None))
    });
    let px = made.or_else(|| Source::from_bytes(&cover?, None)?.thumbnail(max_px)?.pixels(None));
    let px = match px {
        Some(px) => px,
        None => i.path.exists().then(|| blank(m.size))?,
    };
    let full = if m.size[0] > 0 { m.size } else { px.size.map(|n| n as u32) };
    Some(Decoded { px, full, soft: false, meta: None, turn: 1, own: false })
}

/// A dark area with the sides of the video.
fn blank([w, h]: [u32; 2]) -> Pixels {
    let (w, h) = if w > 0 && h > 0 { (w as usize, h as usize) } else { (16, 9) };
    let long = w.max(h);
    let size = [(w * 160 / long).max(1), (h * 160 / long).max(1)];
    Pixels { size, px: vec![eframe::egui::Color32::from_gray(38); size[0] * size[1]] }
}

fn film_info(i: &Item) -> Option<Info> {
    let f = crate::movie::of(&i.path)?;
    let taken = f.taken.and_then(crate::kit::local_time).map(|[y, m, d, h, min]| format!("{y:04}:{m:02}:{d:02} {h:02}:{min:02}:00"));
    Some(Info { size: f.size, orientation: 1, taken, seconds: Some(f.seconds).filter(|s| *s > 0.0), ..Info::default() })
}

/// Whether RAWs are developed with the learned models of macOS where there is time for it.
pub static LEARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The best developing the system has, in display colors or in Display P3. `None` when only the usual one is there.
pub fn finely(i: &Item, max_px: u32, p3: bool) -> Option<Pixels> {
    if i.kind != Kind::Raw || !LEARNED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let bytes = if i.remote { Some(disk::whole(i.id, &i.path, &|| true)?) } else { None };
    let raw = bytes.as_ref().map_or(Raw::File(&i.path), |b| Raw::Bytes(b, &i.ext));
    let px = mac::develop_finely(raw, max_px, p3)?;
    let info = match &bytes {
        Some(b) => Source::from_bytes(b, Some(i.ext.as_str())),
        None => Source::from_path(&i.path),
    }?
    .info();
    same_shape(px.size, info.size).then_some(px)
}

/// The whole photo in Display P3 colors, for saving an edited copy.
pub fn full_p3(i: &Item) -> Option<Pixels> {
    if let Some(px) = finely(i, 40_000, true) {
        return Some(px);
    }
    let bytes;
    let src = if i.remote {
        bytes = disk::whole(i.id, &i.path, &|| true)?;
        Source::from_bytes(&bytes, (i.kind == Kind::Raw).then_some(i.ext.as_str()))?
    } else {
        Source::from_path(&i.path)?
    };
    src.thumbnail(40_000)?.pixels_p3()
}

pub fn thumb_file(dir: &Path, i: &Item, px: u32) -> PathBuf {
    dir.join(format!("{:016x}-{px}.jpg", i.id))
}

/// After settings are written into a photo the file gets a new id, but the image is the same.
pub fn carry(old: u64, new: u64) {
    let Some(dir) = disk::cache_dir() else { return };
    for end in ["400.jpg", "800.jpg", "m.preview", "v.preview", "d.preview"] {
        let _ = std::fs::rename(dir.join(format!("{old:016x}-{end}")), dir.join(format!("{new:016x}-{end}")));
    }
}

/// The preview the camera stored in the file `i`; a thumbnail made from it is saved for the photo `shown`.
fn built_in(i: &Item, shown: &Item, max_px: u32, cache: Option<Cache>) -> Option<Decoded> {
    let r = Reader::open(&i.path, if i.ext == "raf" { disk::HEAD_RAF } else { disk::HEAD })?;
    let e = raw::embedded(&r);
    let j = e.best(max_px)?;
    let data = r.take(j.off, j.len)?;
    if let Some(c) = cache {
        if i.remote && j.len <= if c.keep == Keep::Whole { KEEP_BYTES } else { LIGHT_BYTES } {
            // The largest preview also serves for full screen.
            let largest = e.best(u32::MAX) == Some(j);
            store(&stored_file(c.dir, i, largest), &e, j, &data);
        } else if max_px <= LARGE_PX && (i.remote || j.len > KEEP_BYTES) {
            let src = Source::from_bytes(&data, None)?;
            let pic = src.thumbnail(max_px)?;
            let own = src.info().orientation;
            let turn = if own > 1 { 1 } else { e.orientation };
            if c.keep != Keep::Small || max_px <= THUMB_PX {
                keep(&thumb_file(c.dir, shown, max_px), |f| pic.save_jpeg(f, CACHE_QUALITY, turn));
            } else if let Some(p) = src.thumbnail(THUMB_PX) {
                keep(&thumb_file(c.dir, shown, THUMB_PX), |f| p.save_jpeg(f, CACHE_QUALITY, turn));
            }
            return finish(&e, j, max_px, pic.pixels(None)?.oriented(turn), if own > 1 { own } else { e.orientation });
        }
    }
    show(&e, j, max_px, &data)
}

fn show(e: &Embedded, j: Jpeg, max_px: u32, data: &[u8]) -> Option<Decoded> {
    let src = Source::from_bytes(data, None)?;
    let pic = src.thumbnail(max_px)?;
    // The system has already rotated a preview with its own tag; otherwise the RAW file's tag applies.
    let own = src.info().orientation;
    let turn = if own > 1 { 1 } else { e.orientation };
    finish(e, j, max_px, pic.pixels(None)?.oriented(turn), if own > 1 { own } else { e.orientation })
}

fn finish(e: &Embedded, j: Jpeg, max_px: u32, px: Pixels, turn: u16) -> Option<Decoded> {
    let long = j.w.max(j.h);
    let sensor = if e.sensor[0].max(e.sensor[1]) >= long { e.sensor } else { [j.w, j.h] };
    let landscape = px.size[0] >= px.size[1];
    let (a, b) = (sensor[0].max(sensor[1]), sensor[0].min(sensor[1]));
    let full = if landscape { [a, b] } else { [b, a] };
    Some(Decoded {
        px,
        full,
        soft: (long as f32) < max_px as f32 * 0.7,
        meta: Some(Meta { taken: e.taken.clone(), size: full, more: None }),
        turn: turn.max(1),
        own: true,
    })
}

/// The picture the camera itself made of the shot.
pub fn own_preview(i: &Item, max_px: u32) -> Option<Pixels> {
    let d = built_in(i, i, max_px, None)?;
    (d.px.size[0].max(d.px.size[1]) >= 500).then_some(d.px)
}

// ---------------------------------------------------------------- previews from the NAS on this computer

const MAGIC: &[u8; 4] = b"PFN2";
const HEADER: usize = 48;

fn stored_file(dir: &Path, i: &Item, largest: bool) -> PathBuf {
    dir.join(format!("{:016x}-{}.preview", i.id, if largest { "v" } else { "m" }))
}

fn store(file: &Path, e: &Embedded, j: Jpeg, data: &[u8]) {
    let mut d = Vec::with_capacity(HEADER + data.len());
    d.extend(MAGIC);
    for v in [e.sensor[0], e.sensor[1], j.w, j.h, e.orientation as u32] {
        d.extend(v.to_le_bytes());
    }
    d.extend(e.taken.as_deref().unwrap_or_default().bytes().take(HEADER - d.len()));
    d.resize(HEADER, 0);
    d.extend(data);
    keep(file, |f| std::fs::write(f, &d).is_ok());
}

fn stored(dir: &Path, i: &Item, max_px: u32) -> Option<Decoded> {
    // A smaller preview is enough only for the grid.
    let small = (max_px <= LARGE_PX).then(|| std::fs::read(stored_file(dir, i, false)).ok()).flatten();
    let d = small.or_else(|| std::fs::read(stored_file(dir, i, true)).ok())?;
    let (e, j) = stored_header(&d)?;
    show(&e, j, max_px, &d[HEADER..])
}

fn stored_header(d: &[u8]) -> Option<(Embedded, Jpeg)> {
    if d.len() <= HEADER || !d.starts_with(MAGIC) {
        return None;
    }
    let v = |k: usize| u32::from_le_bytes(d[4 + k * 4..8 + k * 4].try_into().unwrap_or_default());
    let text = d[24..HEADER].split(|b| *b == 0).next().unwrap_or_default();
    let taken = String::from_utf8(text.to_vec()).ok().filter(|t| !t.is_empty());
    let j = Jpeg { off: HEADER, len: d.len() - HEADER, w: v(2), h: v(3) };
    let e = Embedded { jpegs: vec![j], orientation: v(4) as u16, sensor: [v(0), v(1)], taken, more: None };
    Some((e, j))
}

// ---------------------------------------------------------------- metadata

/// Shot details for the info panel.
pub fn info(i: &Item, go: &dyn Fn() -> bool) -> Option<Info> {
    if i.kind == Kind::Video {
        return film_info(i);
    }
    if i.remote {
        if let Some(x) = part_info(i) {
            return Some(x);
        }
        let b = disk::whole(i.id, &i.path, go)?;
        return Some(Source::from_bytes(&b, (i.kind == Kind::Raw).then_some(i.ext.as_str()))?.info());
    }
    Some(Source::from_path(&i.path)?.info())
}

/// Shot data from the start of the file. In a RAF it is in the embedded JPEG, which is right at the start.
fn part_info(i: &Item) -> Option<Info> {
    use raw::Bytes;
    if !has_header(i) {
        return None;
    }
    let r = Reader::open(&i.path, disk::HEAD_META)?;
    let e = raw::header(&r);
    let inner = e.jpegs.first().filter(|_| i.ext == "raf").map_or(0, |j| j.off);
    let part = r.take(inner, disk::HEAD_META.min(r.size() - inner))?;
    let hint = (i.kind == Kind::Raw && inner == 0).then_some(i.ext.as_str());
    let mut x = Source::from_bytes(&part, hint)?.info();
    if e.sensor[0] > 0 {
        x.size = e.full();
    }
    (x.camera.is_some() && x.size[0] > 0).then_some(x)
}

/// Where the camera focused.
pub fn focus(i: &Item) -> Vec<crate::focus::Spot> {
    has_header(i).then(|| Reader::open(&i.path, disk::HEAD_META)).flatten().map_or(Vec::new(), |r| crate::focus::read(&r))
}

/// Capture date and dimensions; the start of the file is enough for them.
pub fn meta(i: &Item) -> Option<Meta> {
    if i.kind == Kind::Video {
        let x = film_info(i).unwrap_or_default();
        return Some(Meta { taken: x.taken, size: x.size, more: Some(Arc::default()) });
    }
    let r = Reader::open(&i.path, disk::HEAD_META)?;
    if has_header(i) {
        let e = raw::whole_header(&r);
        if e.sensor[0] > 0 {
            return Some(Meta { size: e.full(), more: e.more.map(Arc::new), taken: e.taken });
        }
    }
    let from = |x: Info| {
        let more = raw::More { camera: x.camera.unwrap_or_default(), lens: x.lens.unwrap_or_default(), place: x.place };
        (x.size[0] > 0).then(|| Meta { taken: x.taken, size: x.size, more: Some(Arc::new(more)) })
    };
    if i.remote && i.kind == Kind::Image {
        use raw::Bytes;
        let part = r.take(0, disk::HEAD.min(r.size()))?;
        if let Some(m) = Source::from_bytes(&part, None).and_then(|s| from(s.info())) {
            return Some(m);
        }
    }
    if i.remote {
        // The whole file is never downloaded from the network just for two numbers.
        return Some(Meta { more: Some(Arc::default()), ..Meta::default() });
    }
    from(info(i, &|| true)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On real photos: `RAWS=<folder> cargo test --release developing -- --ignored --nocapture`.
    /// Both ways of developing must give the same image. Only reads.
    #[test]
    #[ignore]
    fn developing_both_ways_is_the_same() {
        let dir = std::env::var_os("RAWS").unwrap();
        let l = crate::scan::list(Path::new(&dir)).unwrap();
        let raw: Vec<_> = l.items.iter().filter(|i| i.kind == Kind::Raw).collect();
        for i in raw.iter().step_by((raw.len() / 8).max(1)) {
            let src = Source::from_path(&i.path).unwrap();
            let data = std::fs::read(&i.path).unwrap();
            for max in [3456, 40_000] {
                let t = std::time::Instant::now();
                let old = src.thumbnail(max).unwrap().pixels(None).unwrap();
                let (a, t) = (t.elapsed(), std::time::Instant::now());
                let new = mac::develop(Raw::File(&i.path), max).unwrap();
                let b = t.elapsed();
                assert!(new.px.iter().all(|c| c.a() == 255), "a see-through pixel");
                assert!(same_shape(new.size, src.info().size));
                let from_memory = mac::develop(Raw::Bytes(&data, &i.ext), max).unwrap();
                assert!(from_memory.px == new.px, "a different image from memory");
                let (x, y) = (old.shrunk(600), new.shrunk(600));
                let (w, h) = (x.size[0].min(y.size[0]), x.size[1].min(y.size[1]));
                let mut sum = 0u64;
                for r in 0..h {
                    for c in 0..w {
                        let (p, q) = (x.px[r * x.size[0] + c], y.px[r * y.size[0] + c]);
                        sum += (0..3).map(|k| p[k].abs_diff(q[k]) as u64).sum::<u64>();
                    }
                }
                let mean = sum as f64 / (w * h * 3) as f64;
                println!("{} {:?} {:?}: {a:.0?} -> {b:.0?}, mean difference {mean:.2}", i.name, old.size, new.size);
                assert!(mean < 3.0);
            }
        }
    }

    #[test]
    fn older_formats_open() {
        let dir = std::env::temp_dir().join(format!("blesk-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SGI: a 512-byte header and three 4 × 4 color planes.
        let mut sgi = vec![0u8; 512];
        sgi[..12].copy_from_slice(&[1, 218, 0, 1, 0, 3, 0, 4, 0, 4, 0, 3]);
        sgi[19] = 255;
        sgi.extend([200u8; 48]);
        let mut pic = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4 +X 4\n".to_vec();
        pic.extend([128u8, 128, 128, 129].repeat(16));
        for (name, data) in [("a.sgi", &sgi), ("a.rgb", &sgi), ("a.pic", &pic), ("a.hdr", &pic)] {
            let p = dir.join(name);
            std::fs::write(&p, data).unwrap();
            let i = crate::scan::make_item(p, data.len() as u64, 1, 1, 1, false).unwrap();
            let d = system(&i, 64, None, &|| true);
            assert_eq!(d.map(|d| d.full), Some([4, 4]), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_files_do_not_crash() {
        let dir = std::env::temp_dir().join(format!("blesk-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["jpg", "arw", "raf", "cr3", "png", "heic", "tif", "dng"] {
            for (n, d) in [&b""[..], b"\xFF\xD8\xFF", b"II*\0\x08\0\0\0", &[7; 5000]].iter().enumerate() {
                let p = dir.join(format!("{n}.{ext}"));
                std::fs::write(&p, d).unwrap();
                for remote in [false, true] {
                    let i = crate::scan::make_item(p.clone(), n as u64, 0, 0, 0, remote).unwrap();
                    assert!(quick(&i, 400, Some(Cache { dir: &dir, keep: Keep::Whole }), &|| true).is_none());
                    assert!(system(&i, 20_000, None, &|| true).is_none());
                    let _ = (info(&i, &|| true), meta(&i));
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A list of network photos must not fill the disk with large previews, only an open photo saves one.
    #[test]
    fn only_an_open_photo_saves_a_large_preview() {
        let dir = std::env::temp_dir().join(format!("blesk-light-{}", std::process::id()));
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/Landscape 02.raf");
        let raw = Arc::new(crate::scan::make_item(photo.clone(), 1, 2, 3, 4, true).unwrap());
        let mut jpg = crate::scan::make_item("/x/a.jpg".into(), 5, 6, 7, 8, true).unwrap();
        jpg.twin = Some(raw.clone());
        let saved = |i: &Item, max_px: u32, keep: Keep| {
            std::fs::create_dir_all(&dir).unwrap();
            let d = quick(i, max_px, Some(Cache { dir: &dir, keep }), &|| true).unwrap();
            assert_eq!(d.px.size[0].max(d.px.size[1]), max_px as usize);
            let all: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
            let bytes: u64 = all.iter().map(|f| f.metadata().unwrap().len()).sum();
            std::fs::remove_dir_all(&dir).unwrap();
            (all, bytes)
        };
        for i in [&*raw, &jpg] {
            for (px, keep, made) in [(THUMB_PX, Keep::Small, THUMB_PX), (LARGE_PX, Keep::Small, THUMB_PX), (THUMB_PX, Keep::Shown, THUMB_PX), (LARGE_PX, Keep::Shown, LARGE_PX)] {
                let (all, bytes) = saved(i, px, keep);
                assert_eq!(all, [thumb_file(&dir, i, made)]);
                assert!(bytes < 300_000, "{bytes}");
            }
            assert_eq!(saved(i, THUMB_PX, Keep::Whole).0, [stored_file(&dir, &raw, true)]);
        }
    }

    #[test]
    fn stored_preview_keeps_its_data() {
        let dir = std::env::temp_dir().join(format!("blesk-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let i = crate::scan::make_item("/x/a.arw".into(), 1, 2, 3, 4, true).unwrap();
        let e = Embedded {
            more: None,
            jpegs: vec![],
            orientation: 6,
            sensor: [7952, 5304],
            taken: Some("2024:05:01 12:33:10".into()),
        };
        store(&stored_file(&dir, &i, true), &e, Jpeg { off: 9, len: 3, w: 1616, h: 1080 }, b"abc");
        let d = std::fs::read(stored_file(&dir, &i, true)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let (b, j) = stored_header(&d).unwrap();
        assert_eq!((b.orientation, b.sensor, &b.taken), (6, e.sensor, &e.taken));
        assert_eq!((j.w, &d[j.off..]), (1616, &b"abc"[..]));
        assert!(stored_header(b"PFN2").is_none());
    }
}
