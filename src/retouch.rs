//! Removing things from a photo. The painted-over place is assembled from pieces of the surroundings that
//! join onto it best, and colors are evened out smoothly at its edge. Also does Lightroom's one-source heal.

use crate::disk;
use crate::edit::{turned, unturned};
use crate::mac::{self, Pixels};
use crate::mask::Stroke;
use crate::model;
use crate::scan::hash;
use eframe::egui::Color32;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Replacement assembled from the surroundings.
    Smart,
    /// One source, colors adapt to the surroundings.
    Heal,
    /// One source, exact copy.
    Clone,
    /// A newer kind from Lightroom that Blesk does not know; it only stays in the file.
    Other,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Spot {
    pub kind: Kind,
    /// The painted-over place in the unrotated photo, the same as with masks.
    pub strokes: Arc<Vec<Stroke>>,
    /// Where the source is relative to the place, in fractions of the sides. Smart replacement finds its own,
    /// this one is used by Lightroom.
    pub shift: [f32; 2],
    pub feather: f32,
    pub opacity: f32,
    /// Position in the file, if the place was already there.
    pub origin: Option<usize>,
    /// A place removed in Lightroom; only Lightroom has the replacement itself.
    pub foreign: bool,
    /// Which of the possible smart replacements it is.
    pub variant: u32,
    /// A thing moved from elsewhere: its source is the photo before all repairs.
    pub moved: bool,
}

impl Spot {
    pub fn new(stroke: Stroke) -> Self {
        let r = stroke.dabs.first().map_or(0.05, |d| d[2]);
        let mut s = Self {
            kind: Kind::Smart,
            strokes: Arc::new(vec![stroke]),
            shift: [0.0; 2],
            feather: 0.2,
            opacity: 1.0,
            origin: None,
            foreign: false,
            variant: 0,
            moved: false,
        };
        // Until a better one is found, the source is right next to the place.
        let [l, _, right, _] = s.bounds();
        let far = right - l + 2.5 * r;
        s.shift = [if right + far < 1.0 { far } else { -far }, 0.0];
        s
    }

    /// A new repair with the best fill there is.
    pub fn best(stroke: Stroke) -> Self {
        Self { variant: if model::ready() { MODEL } else { 0 }, ..Self::new(stroke) }
    }

    /// Is the place filled by the downloaded model?
    pub fn modern(&self) -> bool {
        self.kind == Kind::Smart && self.variant >= MODEL
    }

    /// The next of the fills that can be tried here.
    pub fn another(&self) -> u32 {
        let next = self.variant + 1;
        if model::ready() { next % ALL } else { next % MODEL }
    }

    fn dabs(&self) -> impl Iterator<Item = &[f32; 4]> {
        self.strokes.iter().filter(|s| s.value > 0.0).flat_map(|s| &s.dabs)
    }

    fn bounds(&self) -> [f32; 4] {
        self.dabs().fold([1.0, 1.0, 0.0, 0.0], |b, d| [b[0].min(d[0]), b[1].min(d[1]), b[2].max(d[0]), b[3].max(d[1])])
    }

    /// Can the image for `a` be used for `b`? The source for Lightroom changes nothing in the replacement.
    pub fn same_fill(a: &Spot, b: &Spot) -> bool {
        a.kind == b.kind
            && a.strokes == b.strokes
            && (a.variant, a.moved) == (b.variant, b.moved)
            && (a.feather, a.opacity) == (b.feather, b.opacity)
            && (a.kind == Kind::Smart || a.shift == b.shift)
    }

    fn key(&self, salt: u64) -> u64 {
        let mut b = Vec::with_capacity(self.strokes.iter().map(|s| s.dabs.len() * 16).sum());
        for v in self.dabs().flatten() {
            b.extend(((v * 1e6).round() as i32).to_le_bytes());
        }
        // The word only has to stay the same, otherwise finished repairs would be computed again.
        match self.variant {
            0 => hash(&[b"vypln1", &salt.to_le_bytes(), &b]),
            n => hash(&[b"vypln1", &salt.to_le_bytes(), &b, &n.to_le_bytes()]),
        }
    }
}

type Rgb = [f32; 3];
/// Source offset relative to a pixel; `None` outside the filled place.
type Shifts = Vec<Option<[i16; 2]>>;

/// Longer side of the surroundings in which the replacement is searched for.
const WORK: f32 = 640.0;

/// Found replacements: searching takes a while, so it is done only once for each place.
#[derive(Clone)]
struct Found {
    w: usize,
    h: usize,
    at: Arc<Shifts>,
}

static KEPT: Mutex<Vec<(u64, Found)>> = Mutex::new(Vec::new());

fn file(key: u64) -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(disk::cache_dir()?.join(format!("{key:016x}.fill"))) }
}

fn recall(key: u64) -> Option<Found> {
    if let Some(f) = KEPT.lock().ok()?.iter().find(|k| k.0 == key) {
        return Some(f.1.clone());
    }
    let b = std::fs::read(file(key)?).ok()?;
    let n = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let (w, h) = (n(0)? as usize, n(4)? as usize);
    if w == 0 || h == 0 || w.max(h) > 2000 || !(b.len() - 8).is_multiple_of(8) {
        return None;
    }
    let mut at: Shifts = vec![None; w * h];
    for c in b[8..].as_chunks::<8>().0 {
        let i = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as usize;
        *at.get_mut(i)? = Some([i16::from_le_bytes([c[4], c[5]]), i16::from_le_bytes([c[6], c[7]])]);
    }
    let f = Found { w, h, at: Arc::new(at) };
    remember(key, f.clone());
    Some(f)
}

fn remember(key: u64, f: Found) {
    if let Ok(mut k) = KEPT.lock() {
        k.retain(|k| k.0 != key);
        if k.len() >= 48 {
            k.remove(0);
        }
        k.push((key, f));
    }
}

fn keep(key: u64, f: &Found) {
    remember(key, f.clone());
    let Some(to) = file(key) else { return };
    let mut b = Vec::new();
    b.extend((f.w as u32).to_le_bytes());
    b.extend((f.h as u32).to_le_bytes());
    for (i, s) in f.at.iter().enumerate() {
        if let Some([x, y]) = s {
            b.extend((i as u32).to_le_bytes());
            b.extend(x.to_le_bytes());
            b.extend(y.to_le_bytes());
        }
    }
    disk::write_safely(&to, |t| std::fs::write(t, &b).is_ok());
}

/// A downscaled crop of the photo that the computation runs on.
struct Work {
    /// Top left corner of the crop in the photo, and the scale: photo pixels per point.
    from: [usize; 2],
    k: [f32; 2],
    w: usize,
    h: usize,
    /// Photo and source; with smart replacement it is the same image.
    dst: Vec<Rgb>,
    src: Option<Vec<Rgb>>,
    hole: Vec<bool>,
    /// Coverage at the edge of the place.
    cover: Vec<f32>,
}

fn shrink(px: &Pixels, from: [i64; 2], size: [usize; 2], to: [usize; 2]) -> Vec<Rgb> {
    let [w, h] = px.size;
    let mut out = Vec::with_capacity(to[0] * to[1]);
    let span = |i: usize, n: usize, to: usize| (i * n / to, ((i + 1) * n / to).max(i * n / to + 1));
    for y in 0..to[1] {
        let (y0, y1) = span(y, size[1], to[1]);
        for x in 0..to[0] {
            let (x0, x1) = span(x, size[0], to[0]);
            let mut s = [0u32; 3];
            for yy in y0..y1 {
                let row = (from[1] + yy as i64).clamp(0, h as i64 - 1) as usize * w;
                for xx in x0..x1 {
                    let c = px.px[row + (from[0] + xx as i64).clamp(0, w as i64 - 1) as usize];
                    s = [s[0] + c.r() as u32, s[1] + c.g() as u32, s[2] + c.b() as u32];
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f32 * 255.0;
            out.push(s.map(|v| v as f32 / n));
        }
    }
    out
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Source shift in pixels of the photo as it is stored in memory.
fn shift_px(s: &Spot, file: u16, [w, h]: [usize; 2]) -> [i64; 2] {
    let (a, b) = (turned(file, [0.0, 0.0]), turned(file, s.shift));
    [((b[0] - a[0]) * w as f32).round() as i64, ((b[1] - a[1]) * h as f32).round() as i64]
}

impl Work {
    fn new(px: &Pixels, first: &Pixels, file: u16, s: &Spot) -> Option<Self> {
        let [w, h] = px.size;
        let long = w.max(h) as f32;
        let dabs: Vec<[f32; 3]> = s
            .dabs()
            .map(|d| {
                let p = turned(file, [d[0], d[1]]);
                [p[0] * w as f32, p[1] * h as f32, (d[2] * long).max(0.8)]
            })
            .collect();
        let smart = s.kind == Kind::Smart;
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for [x, y, r] in &dabs {
            b = [b[0].min(x - r), b[1].min(y - r), b[2].max(x + r), b[3].max(y + r)];
        }
        let side = (b[2] - b[0]).max(b[3] - b[1]);
        // Another variant also looks for material further away or closer.
        let reach = if s.modern() { 1.0 } else { [1.0, 1.7, 0.6][s.variant as usize % 3] };
        let more = if smart { (side * reach).clamp(long * 0.06, long * 0.5) } else { side * 0.1 + 3.0 };
        let cut = |v: f32, n: usize| v.clamp(0.0, n as f32) as usize;
        let from = [cut(b[0] - more, w), cut(b[1] - more, h)];
        let to = [cut(b[2] + more + 1.0, w), cut(b[3] + more + 1.0, h)];
        if dabs.is_empty() || to[0] < from[0] + 4 || to[1] < from[1] + 4 {
            return None;
        }
        let size = [to[0] - from[0], to[1] - from[1]];
        let k = (size[0].max(size[1]) as f32 / WORK).max(1.0);
        let [ww, wh] = size.map(|n| ((n as f32 / k).round() as usize).max(2));
        let k = [size[0] as f32 / ww as f32, size[1] as f32 / wh as f32];
        // The edge of the removed thing tends to lie a bit further out than one manages to paint over.
        let grow = if smart { 2.0 * k[0].max(1.0) } else { 0.0 };
        let mut cover = vec![0.0f32; ww * wh];
        let soft = if smart { 0.0 } else { s.feather.clamp(0.0, 1.0) };
        for [x, y, r] in &dabs {
            let (cx, cy, r) = ((x - from[0] as f32) / k[0], (y - from[1] as f32) / k[1], (r + grow) / k[0]);
            let span = |c: f32, n: usize| ((c - r).floor().max(0.0) as usize, ((c + r).ceil().max(0.0) as usize).min(n));
            let ((x0, x1), (y0, y1)) = (span(cx, ww), span(cy, wh));
            for py in y0..y1 {
                for p in x0..x1 {
                    let d = (p as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) / r;
                    if d < 1.0 {
                        let a = if soft < 0.02 { 1.0 } else { smooth((1.0 - d) / soft) };
                        let c = &mut cover[py * ww + p];
                        *c = c.max(a.max(0.001));
                    }
                }
            }
        }
        let hole: Vec<bool> = cover.iter().map(|c| *c > 0.0).collect();
        if !hole.contains(&true) || !hole.contains(&false) {
            return None;
        }
        let at = from.map(|n| n as i64);
        let dst = shrink(px, at, size, [ww, wh]);
        let src = (!smart).then(|| {
            let d = shift_px(s, file, px.size);
            shrink(first, [at[0] + d[0], at[1] + d[1]], size, [ww, wh])
        });
        Some(Self { from, k, w: ww, h: wh, dst, src, hole, cover })
    }

    /// Offsets for every point of the hole; a known replacement is only rescaled to this size.
    fn shifts(&self, s: &Spot, salt: u64) -> Option<Arc<Shifts>> {
        if self.src.is_some() {
            return Some(Arc::new(self.hole.iter().map(|h| h.then_some([0, 0])).collect()));
        }
        // The simple fill stands in for the model.
        let s = &if s.modern() { Spot { variant: 0, ..s.clone() } } else { s.clone() };
        let key = s.key(salt);
        if let Some(f) = recall(key).filter(|f| f.w.max(f.h) * 10 >= self.w.max(self.h) * 7) {
            if (f.w, f.h) == (self.w, self.h) {
                return Some(f.at);
            }
            if let Some(at) = self.resized(&f) {
                return Some(Arc::new(at));
            }
        }
        let at = Arc::new(search(&self.dst, &self.hole, self.w, self.h, s.variant)
            .or_else(|| search(&self.dst, &self.hole, self.w, self.h, 0))?);
        keep(key, &Found { w: self.w, h: self.h, at: at.clone() });
        Some(at)
    }

    fn resized(&self, f: &Found) -> Option<Shifts> {
        let k = [f.w as f32 / self.w as f32, f.h as f32 / self.h as f32];
        let mut out: Shifts = vec![None; self.w * self.h];
        for (i, out) in out.iter_mut().enumerate().filter(|(i, _)| self.hole[*i]) {
            let (x, y) = ((i % self.w) as i32, (i / self.w) as i32);
            let c = [((x as f32 + 0.5) * k[0]) as i32, ((y as f32 + 0.5) * k[1]) as i32];
            // The edge of the place may come out one point different; take the nearest known one.
            let near = (0..=4i32).find_map(|r| {
                (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| [dx, dy])).filter(|d| d[0].abs().max(d[1].abs()) == r).find_map(|d| {
                    let (qx, qy) = (c[0] + d[0], c[1] + d[1]);
                    let ok = (0..f.w as i32).contains(&qx) && (0..f.h as i32).contains(&qy);
                    ok.then(|| f.at[qy as usize * f.w + qx as usize]).flatten()
                })
            })?;
            let to = [x + (near[0] as f32 / k[0]).round() as i32, y + (near[1] as f32 / k[1]).round() as i32];
            let to = [to[0].clamp(0, self.w as i32 - 1), to[1].clamp(0, self.h as i32 - 1)];
            *out = Some([(to[0] - x) as i16, (to[1] - y) as i16]);
        }
        Some(out)
    }

    /// Source color for a point shifted by `d`.
    fn source(&self, i: usize, d: [i16; 2], step: [i32; 2]) -> Rgb {
        let x = ((i % self.w) as i32 + d[0] as i32 + step[0]).clamp(0, self.w as i32 - 1) as usize;
        let y = ((i / self.w) as i32 + d[1] as i32 + step[1]).clamp(0, self.h as i32 - 1) as usize;
        self.src.as_ref().unwrap_or(&self.dst)[y * self.w + x]
    }

    fn beside(&self, i: usize, [dx, dy]: [i32; 2]) -> Option<usize> {
        let (x, y) = ((i % self.w) as i32 + dx, (i / self.w) as i32 + dy);
        ((0..self.w as i32).contains(&x) && (0..self.h as i32).contains(&y)).then(|| y as usize * self.w + x as usize)
    }

    /// How much the replacement must be tinted at each point so that no transition shows at the edge:
    /// color changes between neighbors stay as in the source, the edge matches the photo.
    fn blend(&self, at: &Shifts) -> Vec<Rgb> {
        const SIDES: [[i32; 2]; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];
        let cells: Vec<usize> = (0..at.len()).filter(|i| at[*i].is_some()).collect();
        let mut place = vec![u32::MAX; at.len()];
        cells.iter().enumerate().for_each(|(n, i)| place[*i] = n as u32);
        let mut want: Vec<(Rgb, f32, [u32; 4])> = Vec::with_capacity(cells.len());
        let mut now: Vec<Rgb> = Vec::with_capacity(cells.len());
        for &i in &cells {
            let d = at[i].unwrap_or_default();
            let here = self.source(i, d, [0, 0]);
            now.push(here);
            let (mut b, mut n, mut near) = ([0.0f32; 3], 0.0, [u32::MAX; 4]);
            for (side, slot) in SIDES.iter().zip(&mut near) {
                let Some(q) = self.beside(i, *side) else { continue };
                let there = self.source(i, d, *side);
                let mut v: Rgb = std::array::from_fn(|c| here[c] - there[c]);
                match at[q] {
                    Some(e) => {
                        *slot = place[q];
                        let (a, z) = (self.source(q, e, [-side[0], -side[1]]), self.source(q, e, [0, 0]));
                        v = std::array::from_fn(|c| (v[c] + a[c] - z[c]) * 0.5);
                    }
                    None => b = std::array::from_fn(|c| b[c] + self.dst[q][c]),
                }
                b = std::array::from_fn(|c| b[c] + v[c]);
                n += 1.0;
            }
            want.push((b, n, near));
        }
        let start = now.clone();
        let far = (cells.len() as f32).sqrt();
        let w = 2.0 / (1.0 + std::f32::consts::PI / far.max(3.0));
        for _ in 0..((far * 3.5) as usize).clamp(40, 700) {
            for (i, (b, n, near)) in want.iter().enumerate() {
                let mut s = *b;
                for q in near.iter().filter(|q| **q != u32::MAX) {
                    let v = now[*q as usize];
                    s = [s[0] + v[0], s[1] + v[1], s[2] + v[2]];
                }
                let v = &mut now[i];
                for c in 0..3 {
                    v[c] += (s[c] / n - v[c]) * w;
                }
            }
        }
        let mut out = vec![[0.0; 3]; at.len()];
        for (n, i) in cells.iter().enumerate() {
            out[*i] = std::array::from_fn(|c| now[n][c] - start[n][c]);
        }
        out
    }

    /// Fills the place at the full resolution of the photo.
    fn paint(&self, px: &mut Pixels, first: Option<&Pixels>, at: &Shifts, exact: bool, opacity: f32, shift: [i64; 2]) {
        let mut at = at.clone();
        let mut add = if exact { vec![[0.0; 3]; at.len()] } else { self.blend(&at) };
        if first.is_some() && !exact {
            // A moved thing keeps its own colors, only the strip of its old surroundings adapts to the new ones.
            let band = (px.size[0].max(px.size[1]) as f32 * EDGE / self.k[0]).max(1.0);
            for (a, d) in add.iter_mut().zip(depth(&self.hole, self.w, self.h)) {
                let k = 1.0 - smooth((d / band - 0.8) / 1.2);
                *a = a.map(|v| v * k);
            }
        }
        // Points just beyond the edge get a neighbor's offset so the transition has no stair steps.
        let ring: Vec<(usize, [i16; 2])> = (0..at.len())
            .filter(|i| at[*i].is_none())
            .filter_map(|i| {
                let all = [[1, 0], [-1, 0], [0, 1], [0, -1], [1, 1], [-1, 1], [1, -1], [-1, -1]];
                all.iter().find_map(|s| at[self.beside(i, *s)?]).map(|d| (i, d))
            })
            .collect();
        for (i, d) in ring {
            if !exact {
                let s = self.source(i, d, [0, 0]);
                add[i] = std::array::from_fn(|c| self.dst[i][c] - s[c]);
            }
            at[i] = Some(d);
        }
        let [w, h] = px.size;
        let mut out: Vec<(usize, Color32)> = Vec::new();
        let size = [(self.w as f32 * self.k[0]).round() as usize, (self.h as f32 * self.k[1]).round() as usize];
        for y in 0..size[1].min(h - self.from[1]) {
            let fy = ((y as f32 + 0.5) / self.k[1] - 0.5).clamp(0.0, (self.h - 1) as f32);
            let y0 = fy as usize;
            for x in 0..size[0].min(w - self.from[0]) {
                let fx = ((x as f32 + 0.5) / self.k[0] - 0.5).clamp(0.0, (self.w - 1) as f32);
                let x0 = fx as usize;
                let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
                let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
                let near = [
                    (y0 * self.w + x0, (1.0 - tx) * (1.0 - ty)),
                    (y0 * self.w + x1, tx * (1.0 - ty)),
                    (y1 * self.w + x0, (1.0 - tx) * ty),
                    (y1 * self.w + x1, tx * ty),
                ];
                let a: f32 = near.iter().map(|(i, k)| self.cover[*i] * k).sum();
                if a < 0.004 {
                    continue;
                }
                let (mut c, mut sum) = ([0.0f32; 3], 0.0);
                for (i, k) in near {
                    let Some(d) = at[i].filter(|_| k > 0.0) else { continue };
                    let sx = (self.from[0] + x) as i64 + shift[0] + (d[0] as f32 * self.k[0]).round() as i64;
                    let sy = (self.from[1] + y) as i64 + shift[1] + (d[1] as f32 * self.k[1]).round() as i64;
                    let s = first.unwrap_or(px).px[sy.clamp(0, h as i64 - 1) as usize * w + sx.clamp(0, w as i64 - 1) as usize];
                    let s = [s.r(), s.g(), s.b()];
                    c = std::array::from_fn(|n| c[n] + (s[n] as f32 / 255.0 + add[i][n]) * k);
                    sum += k;
                }
                if sum <= 0.0 {
                    continue;
                }
                let i = (self.from[1] + y) * w + self.from[0] + x;
                let old = px.px[i];
                let old = [old.r(), old.g(), old.b()];
                let a = if self.src.is_some() { a } else { smooth(a * 1.6) } * opacity;
                let v: [u8; 3] = std::array::from_fn(|n| {
                    let o = old[n] as f32 / 255.0;
                    ((o + (c[n] / sum - o) * a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                });
                out.push((i, Color32::from_rgb(v[0], v[1], v[2])));
            }
        }
        for (i, c) in out {
            px.px[i] = c;
        }
    }

    /// A single offset that could heal the whole place at once: for Lightroom.
    fn single(&self, at: &Shifts) -> Option<[i16; 2]> {
        let mut count: std::collections::BTreeMap<[i16; 2], (u32, [i32; 2])> = Default::default();
        let mut hole = 0u32;
        let mut b = [i32::MAX, i32::MAX, 0, 0];
        for (i, d) in at.iter().enumerate() {
            let Some(d) = d else { continue };
            hole += 1;
            let c = count.entry(d.map(|v| v.div_euclid(4))).or_default();
            *c = (c.0 + 1, [c.1[0] + d[0] as i32, c.1[1] + d[1] as i32]);
            let (x, y) = ((i % self.w) as i32, (i / self.w) as i32);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        let mut often: Vec<_> = count.values().copied().collect();
        often.sort_by_key(|c| std::cmp::Reverse(c.0));
        let mut tries: Vec<([i32; 2], f32)> =
            often.iter().take(24).map(|(n, s)| (s.map(|v| v / *n as i32), *n as f32 / hole.max(1) as f32)).collect();
        let side = [(b[2] - b[0] + 3) as f32, (b[3] - b[1] + 3) as f32];
        for k in [1.05, 1.4, 1.9] {
            tries.extend((0..16).map(|a| {
                let (s, c) = (a as f32 * std::f32::consts::PI / 8.0).sin_cos();
                ([(c * side[0] * k) as i32, (s * side[1] * k) as i32], 0.0)
            }));
        }
        let ring: Vec<usize> = (0..at.len())
            .filter(|i| at[*i].is_none() && [[2, 0], [-2, 0], [0, 2], [0, -2]].iter().any(|s| self.beside(*i, *s).is_some_and(|q| at[q].is_some())))
            .collect();
        let score = |d: [i32; 2]| {
            let bad = (0..at.len()).filter(|i| at[*i].is_some()).filter(|i| self.beside(*i, d).is_none_or(|q| at[q].is_some())).count();
            if bad as u32 * 50 > hole {
                return None;
            }
            let pairs: Vec<Rgb> = ring
                .iter()
                .filter_map(|i| self.beside(*i, d).map(|q| std::array::from_fn(|c| self.dst[*i][c] - self.dst[q][c])))
                .collect();
            let n = pairs.len().max(1) as f32;
            let mean: Rgb = std::array::from_fn(|c| pairs.iter().map(|p| p[c]).sum::<f32>() / n);
            // The healing evens out a uniform color difference, so it weighs less.
            let rough = pairs.iter().map(|p| (0..3).map(|c| (p[c] - mean[c]).powi(2)).sum::<f32>()).sum::<f32>() / n;
            Some(rough + mean.iter().map(|m| m * m).sum::<f32>() * 0.2)
        };
        tries
            .iter()
            .filter_map(|(d, often)| Some((*d, score(*d)? * (1.0 - 0.5 * often))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|t| t.0.map(|v| v as i16))
    }
}

/// Fills from here on are made by the downloaded model, the ones before are assembled from the surroundings.
pub const MODEL: u32 = 12;
/// How much of the surroundings the model sees, in multiples of the size of the place.
const SEES: [f32; 3] = [2.0, 3.0, 1.5];
/// How many fills can be tried for one place.
pub const ALL: u32 = MODEL + SEES.len() as u32;
/// Longer side of the mask an object is turned into strokes from.
const MASK: usize = 640;
/// How far beyond the found outline an object is covered, in fractions of the longer side.
pub const EDGE: f32 = 0.009;
/// The same for a layer that edits only the object.
pub const TIGHT: f32 = 0.002;

/// How deep inside the mask each point lies: the exact distance to the nearest point outside. An estimate would
/// make large circles reach over the outline here and there, and the edge would be wavy.
fn depth(on: &[bool], w: usize, h: usize) -> Vec<f32> {
    // Lower envelope of parabolas (Felzenszwalb and Huttenlocher), columns first, then rows.
    const FAR: f32 = 1e12;
    let mut all: Vec<f32> = on.iter().map(|o| if *o { FAR } else { 0.0 }).collect();
    let (mut from, mut at, mut start) = (Vec::new(), Vec::new(), Vec::new());
    for (lines, len, step, next) in [(w, h, w, 1), (h, w, 1, w)] {
        for l in 0..lines {
            let place = |i: usize| l * next + i * step;
            from.clear();
            from.extend((0..len).map(|i| all[place(i)]));
            at.clear();
            start.clear();
            for q in (0..len).filter(|q| from[*q] < FAR) {
                let mut s = f32::MIN;
                while let Some(&p) = at.last() {
                    let (p, qf): (usize, f32) = (p, q as f32);
                    s = ((from[q] + qf * qf) - (from[p] + (p * p) as f32)) / (2.0 * (q - p) as f32);
                    if s > start[start.len() - 1] {
                        break;
                    }
                    at.pop();
                    start.pop();
                    s = f32::MIN;
                }
                at.push(q);
                start.push(s);
            }
            let mut k = 0;
            for i in 0..if at.is_empty() { 0 } else { len } {
                while k + 1 < at.len() && start[k + 1] < i as f32 {
                    k += 1;
                }
                all[place(i)] = (i as f32 - at[k] as f32).powi(2) + from[at[k]];
            }
        }
    }
    all.iter().map(|v| if *v < FAR { v.sqrt() } else { f32::MAX }).collect()
}

/// Covers a mask with circles from the largest, so that an object becomes a stroke like one painted by hand:
/// Lightroom understands it too. Circles reach `grow` points beyond the mask.
fn cover(on: &[bool], w: usize, h: usize, grow: f32) -> Vec<[f32; 3]> {
    let far = depth(on, w, h);
    let mut order: Vec<usize> = (0..w * h).filter(|i| on[*i] && far[*i] < f32::MAX).collect();
    order.sort_by(|a, b| far[*b].total_cmp(&far[*a]));
    let mut done = vec![false; w * h];
    let mut out = Vec::new();
    for i in order {
        if done[i] {
            continue;
        }
        // The outline runs halfway between the last point inside and the first one outside.
        let (x, y, r) = ((i % w) as f32, (i / w) as f32, (far[i] - 0.5 + grow).max(1.0));
        out.push([x + 0.5, y + 0.5, r]);
        let span = |c: f32, n: usize| ((c - r).max(0.0) as usize, ((c + r + 1.0) as usize).min(n));
        let ((x0, x1), (y0, y1)) = (span(x, w), span(y, h));
        for py in y0..y1 {
            for p in x0..x1 {
                done[py * w + p] |= (p as f32 - x).hypot(py as f32 - y) <= r;
            }
        }
    }
    out
}

/// Rounds to what the file keeps, so that the same replacement is found after opening.
fn kept(v: f32) -> f32 {
    (v * 1e6).round() / 1e6
}

fn stroke(circles: &[[f32; 3]], [w, h]: [usize; 2], file: u16) -> Stroke {
    let (sw, sh) = (w as f32, h as f32);
    let one = |c: &[f32; 3]| {
        let p = unturned(file, [c[0] / sw, c[1] / sh]);
        [kept(p[0]), kept(p[1]), kept(c[2] / sw.max(sh)), 1.0]
    };
    Stroke { value: 1.0, flow: 1.0, dabs: circles.iter().map(one).collect() }
}

/// Loose hair and other thin things that stick out of an object and that the system leaves out. Points of the
/// picture that differ from their surroundings the same way as the object does and hang on it.
fn wisps(px: &Pixels, o: &mac::Object) -> Vec<usize> {
    let [w, h] = px.size;
    if o.size != px.size || o.on.len() != w * h {
        return Vec::new();
    }
    let long = w.max(h) as f32;
    let (reach, window) = (long * 0.05, (long * 0.012) as usize + 2);
    let gap = (long * 0.0018).ceil() as i32;
    let luma: Vec<f32> = px.px.iter().map(|c| c.r() as f32 * 0.21 + c.g() as f32 * 0.72 + c.b() as f32 * 0.07).collect();
    // Sums over rectangles of what is not the object: count, brightness and its square.
    let mut sum = vec![[0.0f64; 3]; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = [0.0f64; 3];
        for x in 0..w {
            if !o.on[y * w + x] {
                let l = f64::from(luma[y * w + x]);
                row = [row[0] + 1.0, row[1] + l, row[2] + l * l];
            }
            sum[(y + 1) * (w + 1) + x + 1] = std::array::from_fn(|k| sum[y * (w + 1) + x + 1][k] + row[k]);
        }
    }
    let around = |x: usize, y: usize| {
        let (x0, x1) = (x.saturating_sub(window), (x + window + 1).min(w));
        let (y0, y1) = (y.saturating_sub(window), (y + window + 1).min(h));
        let at = |x: usize, y: usize| sum[y * (w + 1) + x];
        let [n, s, q]: [f64; 3] = std::array::from_fn(|k| at(x1, y1)[k] + at(x0, y0)[k] - at(x0, y1)[k] - at(x1, y0)[k]);
        (n > 20.0).then(|| ((s / n) as f32, ((q / n - (s / n).powi(2)).max(0.0) as f32).sqrt()))
    };
    let edge = |i: usize| {
        let (x, y) = (i % w, i / w);
        o.on[i] && ((x > 0 && !o.on[i - 1]) || (x + 1 < w && !o.on[i + 1]) || (y > 0 && !o.on[i - w]) || (y + 1 < h && !o.on[i + w]))
    };
    // Each point remembers where on the object it started from.
    let mut open: Vec<(usize, usize)> = (0..w * h).filter(|i| edge(*i)).map(|i| (i, i)).collect();
    let mut seen = o.on.clone();
    let mut out = Vec::new();
    let most = o.on.iter().filter(|v| **v).count() / 6;
    while let Some((i, start)) = open.pop() {
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        for dy in -gap..=gap {
            for dx in -gap..=gap {
                let (qx, qy) = (x + dx, y + dy);
                if !(0..w as i32).contains(&qx) || !(0..h as i32).contains(&qy) {
                    continue;
                }
                let q = qy as usize * w + qx as usize;
                if seen[q] || ((qx as f32) - (start % w) as f32).hypot(qy as f32 - (start / w) as f32) > reach {
                    continue;
                }
                let Some((mean, spread)) = around(qx as usize, qy as usize) else { continue };
                let d = luma[q] - mean;
                if d.abs() > (spread * 1.8).max(9.0) && d * (luma[start] - mean) > 0.0 {
                    seen[q] = true;
                    out.push(q);
                    open.push((q, start));
                }
            }
        }
        // So much is no longer hair but a pattern behind the object.
        if out.len() > most {
            return Vec::new();
        }
    }
    out
}

/// The object at a place of the unrotated photo as a stroke that covers it. The system notices mainly large
/// things, so for a small one it gets only the surroundings of the click.
/// `edge` says how far beyond the outline it reaches, in fractions of the longer side.
pub fn object(px: &Pixels, file: u16, p: [f32; 2], edge: f32) -> Option<Stroke> {
    let at = turned(file, p);
    let [w, h] = px.size;
    let long = w.max(h) as f32;
    [1.0, 0.5, 0.25, 0.13].into_iter().find_map(|part| {
        let side = (long * part) as usize;
        let size = [w.min(side), h.min(side)];
        if size[0].min(size[1]) < 64 {
            return None;
        }
        let from: [usize; 2] = std::array::from_fn(|k| {
            let c = at[k].clamp(0.0, 1.0) * px.size[k] as f32 - size[k] as f32 * 0.5;
            (c.max(0.0) as usize).min(px.size[k] - size[k])
        });
        let inside: [f32; 2] = std::array::from_fn(|k| (at[k] * px.size[k] as f32 - from[k] as f32) / size[k] as f32);
        let cut;
        let look = if size == px.size {
            px
        } else {
            let rows = px.px.chunks_exact(w).skip(from[1]).take(size[1]);
            cut = Pixels { size, px: rows.flat_map(|r| &r[from[0]..from[0] + size[0]]).copied().collect() };
            &cut
        };
        let o = mac::object_at(look, Some(inside))?;
        // What fills the whole cutout is a part of something larger.
        if o.on.iter().filter(|v| **v).count() * 10 > o.on.len() * 7 {
            return None;
        }
        // An edit of the object should not touch what shows through its hair.
        let hair = if edge < EDGE { Vec::new() } else { wisps(look, &o) };
        let circles = outline(&o, &hair, size, from, edge);
        (!circles.is_empty()).then(|| stroke(&circles, px.size, file))
    })
}

/// A selection made by clicks as a stroke. It covers the whole photo of the given size.
pub fn selected(o: &mac::Object, size: [usize; 2], file: u16, edge: f32) -> Option<Stroke> {
    let circles = outline(o, &[], size, [0, 0], edge);
    (!circles.is_empty()).then(|| stroke(&circles, size, file))
}

/// Circles that cover an object found in a cutout of the photo; `more` are other points of the cutout to cover.
fn outline(o: &mac::Object, more: &[usize], size: [usize; 2], from: [usize; 2], edge: f32) -> Vec<[f32; 3]> {
    let k = (o.size[0].max(o.size[1]) as f32 / MASK as f32).max(1.0);
    let small = o.size.map(|n| ((n as f32 / k).round() as usize).max(1));
    let mut on: Vec<bool> = (0..small[0] * small[1])
        .map(|i| {
            let (x, y) = (i % small[0] * o.size[0] / small[0], i / small[0] * o.size[1] / small[1]);
            o.on[y * o.size[0] + x]
        })
        .collect();
    for i in more {
        on[(i / size[0] * small[1] / size[1]) * small[0] + i % size[0] * small[0] / size[0]] = true;
    }
    // Photo pixels per point of the mask. Hair and a soft edge lie outside the mask.
    let scale = size[0] as f32 / small[0] as f32;
    let grow = small[0].max(small[1]) as f32 * edge;
    cover(&on, small[0], small[1], grow).iter().map(|[x, y, r]| [x * scale + from[0] as f32, y * scale + from[1] as f32, r * scale]).collect()
}

/// Moves what the place `i` covers by `d`; the hole left behind stays filled from the surroundings.
/// With `keep` the thing also stays where it was. Returns the position of the moved thing.
pub fn relocate(spots: &mut Vec<Spot>, i: usize, d: [f32; 2], keep: bool) -> usize {
    let d = d.map(kept);
    let strokes = spots[i].strokes.iter().filter(|s| s.value > 0.0).map(|s| Stroke {
        dabs: s.dabs.iter().map(|b| [kept(b[0] + d[0]), kept(b[1] + d[1]), b[2], b[3]]).collect(),
        ..s.clone()
    });
    let there = Spot {
        kind: Kind::Heal,
        strokes: Arc::new(strokes.collect()),
        shift: d.map(|v| -v),
        feather: 0.0,
        opacity: 1.0,
        origin: None,
        foreign: false,
        variant: 0,
        moved: true,
    };
    if keep {
        spots[i] = there;
        return i;
    }
    // The old place is filled first, so that the two may overlap.
    spots.insert(i + 1, there);
    i + 1
}

/// Repairs the photo at all places. `file` is the orientation the pixels are stored with in memory,
/// `salt` tells photos apart, so that identically drawn places do not mix up their replacements.
pub fn apply(px: &mut Pixels, file: u16, spots: &[Spot], salt: u64) {
    let first = spots.iter().any(|s| s.moved).then(|| px.clone());
    apply_on(px, first.as_ref(), file, spots, salt);
}

/// The same when some repairs are already done; `first` is the photo without any.
pub fn apply_on(px: &mut Pixels, first: Option<&Pixels>, file: u16, spots: &[Spot], salt: u64) {
    for s in spots.iter().filter(|s| s.kind != Kind::Other) {
        if s.modern()
            && let Some(p) = Patch::of(px, file, s, salt)
        {
            p.paint(px, s.opacity);
            continue;
        }
        let first = first.filter(|_| s.moved && s.kind != Kind::Smart);
        let Some(w) = Work::new(px, first.unwrap_or(px), file, s) else { continue };
        let Some(at) = w.shifts(s, salt) else { continue };
        let shift = if s.kind == Kind::Smart { [0, 0] } else { shift_px(s, file, px.size) };
        w.paint(px, first, &at, s.kind == Kind::Clone, s.opacity, shift);
    }
}

/// The best single source for a place, in fractions of the unrotated photo. `px` is the photo before healing.
pub fn source(px: &Pixels, file: u16, s: &Spot, salt: u64) -> Option<[f32; 2]> {
    let w = Work::new(px, px, file, s)?;
    // The model has no source; the best one is then chosen only by how it fits the edge.
    let at = if s.modern() { Arc::new(w.hole.iter().map(|h| h.then_some([0, 0])).collect()) } else { w.shifts(s, salt)? };
    let d = w.single(&at)?;
    let v = [d[0] as f32 * w.k[0] / px.size[0] as f32, d[1] as f32 * w.k[1] / px.size[1] as f32];
    // Back to the unrotated photo.
    let back = match file {
        6 => 8,
        8 => 6,
        o => o,
    };
    let (a, b) = (turned(back, [0.0, 0.0]), turned(back, v));
    Some([b[0] - a[0], b[1] - a[1]])
}

// ---------------------------------------------------------------- filling by the model

/// How far beyond the painted place the model fills, in fractions of the longer side: an edge is never sharp.
const SPILL: f32 = 0.006;
/// The smallest surroundings the model gets, in fractions of the longer side.
const LEAST: f32 = 0.13;

/// A square of the photo made by the model.
#[derive(Clone)]
struct Fill {
    /// How many photo pixels it was made from along the side; a larger photo needs a finer one.
    fine: u32,
    rgb: Arc<Vec<[u8; 3]>>,
}

static FILLS: Mutex<Vec<(u64, Fill)>> = Mutex::new(Vec::new());

impl Fill {
    fn recall(key: u64) -> Option<Fill> {
        if let Some(f) = FILLS.lock().ok()?.iter().find(|k| k.0 == key) {
            return Some(f.1.clone());
        }
        let b = std::fs::read(file(key)?).ok()?;
        let (fine, picture) = b.split_first_chunk::<4>()?;
        let p = image::load_from_memory_with_format(picture, image::ImageFormat::Png).ok()?.into_rgb8();
        if p.dimensions() != (model::SIDE as u32, model::SIDE as u32) {
            return None;
        }
        let f = Fill { fine: u32::from_le_bytes(*fine), rgb: Arc::new(p.as_raw().as_chunks::<3>().0.to_vec()) };
        f.remember(key);
        Some(f)
    }

    fn remember(&self, key: u64) {
        if let Ok(mut k) = FILLS.lock() {
            k.retain(|k| k.0 != key);
            if k.len() >= 24 {
                k.remove(0);
            }
            k.push((key, self.clone()));
        }
    }

    fn keep(&self, key: u64) {
        self.remember(key);
        let Some(to) = file(key) else { return };
        let side = model::SIDE as u32;
        let Some(p) = image::RgbImage::from_raw(side, side, self.rgb.as_flattened().to_vec()) else { return };
        let mut png = std::io::Cursor::new(Vec::new());
        if p.write_to(&mut png, image::ImageFormat::Png).is_ok() {
            let b = [&self.fine.to_le_bytes()[..], png.get_ref()].concat();
            disk::write_safely(&to, |t| std::fs::write(t, &b).is_ok());
        }
    }
}

struct Patch {
    /// Top left corner of the square in the photo and photo pixels per point; the square may reach beyond the photo.
    from: [f32; 2],
    k: f32,
    dabs: Vec<[f32; 3]>,
    fill: Fill,
}

/// The place mirrored back into the photo.
fn mirrored(v: i64, n: usize) -> usize {
    let n = n as i64;
    let v = v.rem_euclid(2 * n);
    (if v < n { v } else { 2 * n - 1 - v }) as usize
}

impl Patch {
    fn of(px: &Pixels, file: u16, s: &Spot, salt: u64) -> Option<Self> {
        const N: usize = model::SIDE;
        let size = px.size.map(|n| n as f32);
        let long = size[0].max(size[1]);
        let dabs: Vec<[f32; 3]> = s
            .dabs()
            .map(|d| {
                let p = turned(file, [d[0], d[1]]);
                [p[0] * size[0], p[1] * size[1], ((d[2] + SPILL) * long).max(1.5)]
            })
            .collect();
        let mut b = [size[0], size[1], 0.0, 0.0];
        for [x, y, r] in &dabs {
            b = [b[0].min(x - r), b[1].min(y - r), b[2].max(x + r), b[3].max(y + r)];
        }
        let b = [b[0].max(0.0), b[1].max(0.0), b[2].min(size[0]), b[3].min(size[1])];
        if b[2] - b[0] < 1.0 || b[3] - b[1] < 1.0 || px.size[0].min(px.size[1]) < 8 {
            return None;
        }
        let sees = SEES[(s.variant - MODEL) as usize % SEES.len()];
        let side = ((b[2] - b[0]).max(b[3] - b[1]) * sees).clamp(long * LEAST, long).max(8.0);
        let from: [f32; 2] = std::array::from_fn(|i| {
            let (c, n) = ((b[i] + b[i + 2]) * 0.5, size[i]);
            if side >= n { (n - side) * 0.5 } else { (c - side * 0.5).clamp(0.0, n - side) }
        });
        let k = side / N as f32;
        let fine = side.min(N as f32) as u32;
        let key = s.key(salt);
        if let Some(fill) = Fill::recall(key).filter(|f| f.fine * 10 >= fine * 7) {
            return Some(Self { from, k, dabs, fill });
        }
        if !model::ready() {
            return None;
        }
        let mut hole = vec![false; N * N];
        for [x, y, r] in &dabs {
            // Every point the place touches, at least a little.
            let (cx, cy, r) = ((x - from[0]) / k, (y - from[1]) / k, r / k + 0.8);
            let span = |c: f32| ((c - r).clamp(0.0, N as f32) as usize, (c + r + 1.0).clamp(0.0, N as f32) as usize);
            let ((x0, x1), (y0, y1)) = (span(cx), span(cy));
            for py in y0..y1 {
                for p in x0..x1 {
                    hole[py * N + p] |= (p as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) < r;
                }
            }
        }
        if !hole.contains(&false) {
            return None;
        }
        let cells = |i: usize| -> Vec<Vec<usize>> {
            (0..N)
                .map(|n| {
                    let a = (from[i] + n as f32 * k).floor() as i64;
                    let z = ((from[i] + (n + 1) as f32 * k).floor() as i64).max(a + 1);
                    (a..z).map(|v| mirrored(v, px.size[i])).collect()
                })
                .collect()
        };
        let (columns, rows) = (cells(0), cells(1));
        let mut rgb = Vec::with_capacity(N * N);
        for ys in &rows {
            for xs in &columns {
                let mut sum = [0u32; 3];
                for y in ys {
                    for x in xs {
                        let c = px.px[y * px.size[0] + x];
                        sum = [sum[0] + c.r() as u32, sum[1] + c.g() as u32, sum[2] + c.b() as u32];
                    }
                }
                let n = (xs.len() * ys.len()) as u32;
                rgb.push(sum.map(|v| ((v + n / 2) / n) as u8));
            }
        }
        let made = model::fill(&rgb, &hole)?;
        // Only the hole is needed later, the rest would just take up the disk. A small margin serves the transition.
        let near = |i: usize| {
            let (x, y) = (i % N, i / N);
            (y.saturating_sub(1)..(y + 2).min(N)).any(|y| hole[y * N + x.saturating_sub(1)..y * N + (x + 2).min(N)].contains(&true))
        };
        let rgb = (0..N * N).map(|i| if near(i) { made[i] } else { [0; 3] }).collect();
        let fill = Fill { fine, rgb: Arc::new(rgb) };
        fill.keep(key);
        Some(Self { from, k, dabs, fill })
    }

    /// The strength of the noise around the place. A smooth fill in a grainy photo would stand out.
    fn grain(&self, px: &Pixels) -> f32 {
        if self.k < 1.2 {
            return 0.0;
        }
        let [w, h] = px.size;
        let luma = |x: usize, y: usize| {
            let c = px.px[y * w + x];
            c.r() as f32 * 0.21 + c.g() as f32 * 0.72 + c.b() as f32 * 0.07
        };
        let side = self.k * model::SIDE as f32;
        let mut all: Vec<f32> = (0..60 * 60)
            .filter_map(|i| {
                let at = |n: usize, from: f32| (from + (n as f32 + 0.5) * side / 60.0) as i64;
                let (x, y) = (at(i % 60, self.from[0]), at(i / 60, self.from[1]));
                let inside = x > 0 && y > 0 && x + 1 < w as i64 && y + 1 < h as i64;
                let free = || self.dabs.iter().all(|d| (d[0] - x as f32).hypot(d[1] - y as f32) > d[2]);
                (inside && free()).then(|| {
                    let (x, y) = (x as usize, y as usize);
                    (luma(x, y) - (luma(x - 1, y) + luma(x + 1, y) + luma(x, y - 1) + luma(x, y + 1)) * 0.25).abs()
                })
            })
            .collect();
        if all.len() < 50 {
            return 0.0;
        }
        let mid = all.len() / 2;
        // From the median difference to the deviation of the noise itself.
        (*all.select_nth_unstable_by(mid, f32::total_cmp).1 / 0.6745 / 1.118).min(6.0)
    }

    fn paint(&self, px: &mut Pixels, opacity: f32) {
        const N: usize = model::SIDE;
        let [w, h] = px.size;
        let grain = self.grain(px);
        let span = |i: usize, n: usize| {
            let a = self.dabs.iter().map(|d| d[i] - d[2]).fold(f32::MAX, f32::min);
            let z = self.dabs.iter().map(|d| d[i] + d[2]).fold(f32::MIN, f32::max);
            (a.clamp(0.0, n as f32) as usize, ((z + 1.0).clamp(0.0, n as f32) as usize))
        };
        let ((left, right), (top, bottom)) = (span(0, w), span(1, h));
        let soft = (w.max(h) as f32 * 0.0015).max(1.0);
        let mut cover = vec![0.0f32; right - left];
        for y in top..bottom {
            cover.fill(0.0);
            for [cx, cy, r] in &self.dabs {
                let dy = y as f32 + 0.5 - cy;
                let half = (r * r - dy * dy).max(0.0).sqrt();
                let edge = |v: f32| (v - left as f32).clamp(0.0, (right - left) as f32) as usize;
                let (a, z) = (edge(cx - half), edge(cx + half + 1.0));
                for (x, c) in cover[a..z].iter_mut().enumerate() {
                    let d = ((a + x + left) as f32 + 0.5 - cx).hypot(dy);
                    *c = c.max(((r - d) / soft).clamp(0.0, 1.0));
                }
            }
            for (x, a) in cover.iter().enumerate().filter(|c| *c.1 > 0.0) {
                let x = x + left;
                let at = |v: usize, from: f32| ((v as f32 + 0.5 - from) / self.k - 0.5).clamp(0.0, N as f32 - 1.001);
                let (fx, fy) = (at(x, self.from[0]), at(y, self.from[1]));
                let (i, tx, ty) = (fy as usize * N + fx as usize, fx.fract(), fy.fract());
                let q = &self.fill.rgb;
                // The same noise at every opening of the photo.
                let noise = if grain > 0.0 {
                    let mut r = Random(((y * w + x) as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
                    ((0..4).map(|_| r.next(1000) as f32).sum::<f32>() / 1000.0 - 2.0) * 1.73 * grain
                } else {
                    0.0
                };
                let c = &mut px.px[y * w + x];
                let old = [c.r(), c.g(), c.b()];
                let v: [u8; 3] = std::array::from_fn(|n| {
                    let g = |i: usize| q[i][n] as f32;
                    let new = (g(i) * (1.0 - tx) + g(i + 1) * tx) * (1.0 - ty) + (g(i + N) * (1.0 - tx) + g(i + N + 1) * tx) * ty;
                    let o = old[n] as f32;
                    (o + (new + noise - o) * smooth(*a) * opacity).round().clamp(0.0, 255.0) as u8
                });
                *c = Color32::from_rgb(v[0], v[1], v[2]);
            }
        }
    }
}

// ---------------------------------------------------------------- searching for a replacement

struct Random(u64);

impl Random {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 20) % n.max(1) as u64) as usize
    }
}

struct Level {
    w: usize,
    h: usize,
    px: Vec<Rgb>,
    hole: Vec<bool>,
    /// The side of the surroundings nothing is taken from: 0 none, 1 left, 2 right, 3 top, 4 bottom.
    bar: u32,
}

impl Level {
    /// A half-size image; colors are taken only from points outside the hole.
    fn half(&self) -> Level {
        let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let (mut px, mut hole) = (Vec::with_capacity(w * h), Vec::with_capacity(w * h));
        for y in 0..h {
            for x in 0..w {
                let (mut s, mut n) = ([0.0f32; 3], 0.0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (sx, sy) = (x * 2 + dx, y * 2 + dy);
                    if sx < self.w && sy < self.h && !self.hole[sy * self.w + sx] {
                        s = std::array::from_fn(|c| s[c] + self.px[sy * self.w + sx][c]);
                        n += 1.0;
                    }
                }
                hole.push(n == 0.0);
                px.push(if n > 0.0 { s.map(|v| v / n) } else { [0.0; 3] });
            }
        }
        Level { w, h, px, hole, bar: self.bar }
    }

    /// First guess: colors spill into the hole from the edge.
    fn flood(&mut self) {
        let mut open = self.hole.clone();
        while open.contains(&true) {
            let was = open.clone();
            let mut any = false;
            for i in (0..open.len()).filter(|i| was[*i]) {
                let (x, y) = (i % self.w, i / self.w);
                let (mut s, mut n) = ([0.0f32; 3], 0.0);
                for yy in y.saturating_sub(1)..(y + 2).min(self.h) {
                    for xx in x.saturating_sub(1)..(x + 2).min(self.w) {
                        let q = yy * self.w + xx;
                        if !was[q] {
                            s = std::array::from_fn(|c| s[c] + self.px[q][c]);
                            n += 1.0;
                        }
                    }
                }
                if n > 0.0 {
                    self.px[i] = s.map(|v| v / n);
                    open[i] = false;
                    any = true;
                }
            }
            if !any {
                return;
            }
        }
    }
}

struct Match<'a> {
    l: &'a mut Level,
    /// Half the side of the compared square.
    r: i32,
    /// Centers of squares that fit entirely outside the hole.
    good: Vec<bool>,
    list: Vec<u32>,
    /// Points whose square reaches into the hole.
    active: Vec<u32>,
    to: Vec<[i32; 2]>,
    d: Vec<f32>,
    /// Closer to the edge of the hole the guess is more certain.
    trust: Vec<f32>,
}

impl<'a> Match<'a> {
    fn new(l: &'a mut Level, r: i32) -> Option<Self> {
        let (w, h) = (l.w as i32, l.h as i32);
        // A summed-area table tells right away whether a square contains a piece of the hole.
        let mut sum = vec![0u32; (l.w + 1) * (l.h + 1)];
        for y in 0..l.h {
            for x in 0..l.w {
                let s = |x: usize, y: usize| sum[y * (l.w + 1) + x];
                let v = s(x, y + 1) + s(x + 1, y) - s(x, y) + u32::from(l.hole[y * l.w + x]);
                sum[(y + 1) * (l.w + 1) + x + 1] = v;
            }
        }
        let full = |x: i32, y: i32| {
            let c = |v: i32, n: i32| v.clamp(0, n) as usize;
            let (x0, y0, x1, y1) = (c(x - r, w), c(y - r, h), c(x + r + 1, w), c(y + r + 1, h));
            let s = |x: usize, y: usize| sum[y * (l.w + 1) + x];
            s(x1, y1) + s(x0, y0) - s(x0, y1) - s(x1, y0)
        };
        let n = l.w * l.h;
        let (mut good, mut list, mut active) = (vec![false; n], Vec::new(), Vec::new());
        for i in 0..n {
            let (x, y) = ((i % l.w) as i32, (i / l.w) as i32);
            if full(x, y) > 0 {
                active.push(i as u32);
            } else if match l.bar {
                1 => x * 2 < w,
                2 => x * 2 >= w,
                3 => y * 2 < h,
                4 => y * 2 >= h,
                _ => false,
            } {
                // Not from this side.
            } else if x >= r && y >= r && x < w - r && y < h - r {
                good[i] = true;
                list.push(i as u32);
            }
        }
        if list.len() < 24 {
            return None;
        }
        let mut trust = vec![1.0f32; n];
        let mut edge: Vec<usize> = (0..n).filter(|i| !l.hole[*i]).collect();
        let mut seen: Vec<bool> = l.hole.iter().map(|h| !h).collect();
        let mut k = 1.0;
        while !edge.is_empty() {
            k *= 0.8;
            let mut next = Vec::new();
            for i in edge {
                let (x, y) = (i % l.w, i / l.w);
                for q in [(x > 0).then(|| i - 1), (x + 1 < l.w).then(|| i + 1), (y > 0).then(|| i - l.w), (y + 1 < l.h).then(|| i + l.w)] {
                    if let Some(q) = q.filter(|q| !seen[*q]) {
                        seen[q] = true;
                        trust[q] = f32::max(k, 0.02);
                        next.push(q);
                    }
                }
            }
            edge = next;
        }
        Some(Self { l, r, good, list, active, to: vec![[0; 2]; n], d: vec![f32::MAX; n], trust })
    }

    #[inline]
    fn far(&self, x: i32, y: i32, to: [i32; 2], best: f32) -> f32 {
        let (w, h, r) = (self.l.w as i32, self.l.h as i32, self.r);
        let (x0, x1) = ((-r).max(-x), r.min(w - 1 - x));
        let (y0, y1) = ((-r).max(-y), r.min(h - 1 - y));
        let n = ((x1 - x0 + 1) * (y1 - y0 + 1)) as f32;
        let limit = best * n;
        let mut s = 0.0;
        for dy in y0..=y1 {
            let a = ((y + dy) * w + x + x0) as usize;
            let b = ((to[1] + dy) * w + to[0] + x0) as usize;
            let len = (x1 - x0 + 1) as usize;
            for (p, q) in self.l.px[a..a + len].iter().zip(&self.l.px[b..b + len]) {
                let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
                s += d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            }
            if s >= limit {
                return f32::MAX;
            }
        }
        s / n
    }

    fn ok(&self, to: [i32; 2]) -> bool {
        (0..self.l.w as i32).contains(&to[0]) && (0..self.l.h as i32).contains(&to[1]) && self.good[to[1] as usize * self.l.w + to[0] as usize]
    }

    fn pick(&self, rnd: &mut Random) -> [i32; 2] {
        let i = self.list[rnd.next(self.list.len())] as usize;
        [(i % self.l.w) as i32, (i / self.l.w) as i32]
    }

    /// One round: a good offset spreads to neighbors, and random places are tried as well.
    fn round(&mut self, back: bool, rnd: &mut Random) {
        let w = self.l.w as i32;
        let n = self.active.len();
        for k in 0..n {
            let i = self.active[if back { n - 1 - k } else { k }] as usize;
            let (x, y) = (i as i32 % w, i as i32 / w);
            let (mut best, mut to) = (self.d[i], self.to[i]);
            let s = if back { 1 } else { -1 };
            for (dx, dy) in [(s, 0), (0, s)] {
                let (qx, qy) = (x + dx, y + dy);
                if !(0..w).contains(&qx) || !(0..self.l.h as i32).contains(&qy) {
                    continue;
                }
                let q = (qy * w + qx) as usize;
                if self.d[q] == f32::MAX {
                    continue;
                }
                let t = [self.to[q][0] - dx, self.to[q][1] - dy];
                if t != to && self.ok(t) {
                    let d = self.far(x, y, t, best);
                    if d < best {
                        (best, to) = (d, t);
                    }
                }
            }
            let mut reach = w.max(self.l.h as i32);
            while reach >= 1 {
                let mut roll = |c: i32| c + rnd.next(2 * reach as usize + 1) as i32 - reach;
                let t = [roll(to[0]), roll(to[1])];
                if self.ok(t) {
                    let d = self.far(x, y, t, best);
                    if d < best {
                        (best, to) = (d, t);
                    }
                }
                reach /= 2;
            }
            (self.d[i], self.to[i]) = (best, to);
        }
    }

    fn measure(&mut self) {
        for k in 0..self.active.len() {
            let i = self.active[k] as usize;
            let (x, y) = ((i % self.l.w) as i32, (i / self.l.w) as i32);
            self.d[i] = self.far(x, y, self.to[i], f32::MAX);
        }
    }

    /// Color of every hole point as a consensus of all the squares that cover it.
    fn vote(&mut self) {
        let mut all: Vec<f32> = self.active.iter().map(|i| self.d[*i as usize]).filter(|d| *d < f32::MAX).collect();
        if all.is_empty() {
            return;
        }
        let at = (all.len() * 3 / 4).min(all.len() - 1);
        let mid = *all.select_nth_unstable_by(at, f32::total_cmp).1;
        let k = -1.0 / (2.0 * mid.max(1e-5));
        let (w, h, r) = (self.l.w as i32, self.l.h as i32, self.r);
        let mut new = Vec::new();
        for i in (0..self.l.hole.len()).filter(|i| self.l.hole[*i]) {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let (mut s, mut n) = ([0.0f32; 3], 0.0);
            for qy in (y - r).max(0)..=(y + r).min(h - 1) {
                for qx in (x - r).max(0)..=(x + r).min(w - 1) {
                    let q = (qy * w + qx) as usize;
                    if self.d[q] == f32::MAX {
                        continue;
                    }
                    let t = self.to[q];
                    let c = self.l.px[((t[1] + y - qy) * w + t[0] + x - qx) as usize];
                    let g = (self.d[q] * k).exp() * self.trust[q] + 1e-9;
                    s = [s[0] + c[0] * g, s[1] + c[1] * g, s[2] + c[2] * g];
                    n += g;
                }
            }
            if n > 0.0 {
                new.push((i, s.map(|v| v / n)));
            }
        }
        for (i, c) in new {
            self.l.px[i] = c;
        }
    }
}

/// For every point of the hole, finds a place in the surroundings to copy it from.
/// From the smallest image, where the overall structure is decided, to the largest with the details.
fn search(px: &[Rgb], hole: &[bool], w: usize, h: usize, variant: u32) -> Option<Shifts> {
    let mut levels = vec![Level { w, h, px: px.to_vec(), hole: hole.to_vec(), bar: variant % 5 }];
    while let Some(l) = levels.last()
        && l.w.min(l.h) >= 28
        && l.hole.contains(&true)
    {
        let next = l.half();
        if !next.hole.contains(&true) {
            break;
        }
        levels.push(next);
    }
    let mut rnd = Random(0x9E37_79B9_7F4A_7C15 ^ u64::from(variant).wrapping_mul(0xA24B_AED4_963E_E407));
    let mut before: Option<(usize, usize, Vec<[i32; 2]>, Vec<f32>)> = None;
    let last = levels.len() - 1;
    let mut out = None;
    for (n, l) in levels.iter_mut().enumerate().rev() {
        let (lw, lh) = (l.w, l.h);
        if before.is_none() {
            l.flood();
        }
        // A small neighborhood may have no room for large squares.
        let Some(r) = [3, 2, 1].into_iter().find(|r| Match::new(l, *r).is_some()) else { continue };
        let Some(mut m) = Match::new(l, r) else { continue };
        for k in 0..m.active.len() {
            let i = m.active[k] as usize;
            let (x, y) = (i % lw, i / lw);
            let from = before.as_ref().and_then(|(pw, ph, to, d)| {
                let q = (y / 2).min(ph - 1) * pw + (x / 2).min(pw - 1);
                let t = [to[q][0] * 2 + (x % 2) as i32, to[q][1] * 2 + (y % 2) as i32];
                (d[q] < f32::MAX && m.ok(t)).then_some(t)
            });
            m.to[i] = from.unwrap_or_else(|| m.pick(&mut rnd));
            m.d[i] = 1.0;
        }
        if before.is_some() {
            m.vote();
        }
        let rounds = if n == last { 14 } else { 3 + n * 2 };
        for k in 0..rounds {
            m.measure();
            m.round(k % 2 == 1, &mut rnd);
            m.round(k % 2 == 0, &mut rnd);
            m.vote();
        }
        if n == 0 {
            let at = (0..lw * lh)
                .map(|i| m.l.hole[i].then(|| [(m.to[i][0] - (i % lw) as i32) as i16, (m.to[i][1] - (i / lw) as i32) as i16]))
                .collect();
            out = Some(at);
        }
        before = Some((lw, lh, std::mem::take(&mut m.to), std::mem::take(&mut m.d)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sky with a gradient, grass texture below and a straight horizon.
    fn scene(w: usize, h: usize) -> Pixels {
        let mut r = Random(77);
        let noise: Vec<u8> = (0..64 * 64).map(|_| r.next(60) as u8).collect();
        let px = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                if y * 2 < h {
                    let k = (y * 160 / h) as u8;
                    Color32::from_rgb(70 + k, 110 + k, 190)
                } else {
                    let n = noise[(y * 640 / h % 64) * 64 + x * 960 / w % 64];
                    Color32::from_rgb(50 + n / 2, 90 + n, 40)
                }
            })
            .collect();
        Pixels { size: [w, h], px }
    }

    /// A red post across the horizon and a stroke that covers it.
    fn post(p: &mut Pixels) -> Spot {
        let [w, h] = p.size;
        for y in h * 35 / 100..h * 65 / 100 {
            for x in w * 48 / 100..w * 52 / 100 {
                p.px[y * w + x] = Color32::from_rgb(230, 20, 20);
            }
        }
        let dabs = (0..=16).map(|i| [0.5, 0.34 + 0.02 * i as f32, 0.028, 0.5]).collect();
        Spot::new(Stroke { value: 1.0, flow: 1.0, dabs })
    }

    fn far(a: &Pixels, b: &Pixels) -> f32 {
        let d = |a: &Color32, b: &Color32| (0..3).map(|i| a[i].abs_diff(b[i]) as f32).sum::<f32>() / 3.0;
        let [w, h] = a.size;
        let inside = |i: usize| (w * 47 / 100..w * 53 / 100).contains(&(i % w)) && (h * 34 / 100..h * 66 / 100).contains(&(i / w));
        let all: Vec<f32> = (0..a.px.len()).filter(|i| inside(*i)).map(|i| d(&a.px[i], &b.px[i])).collect();
        all.iter().sum::<f32>() / all.len() as f32
    }

    #[test]
    fn depth_is_exact() {
        let [w, h] = [31usize, 23];
        // Something irregular with several holes.
        let on: Vec<bool> = (0..w * h).map(|i| (i * 7919 + i * i * 31) % 97 > 3).collect();
        let out: Vec<_> = (0..w * h).filter(|i| !on[*i]).collect();
        let near = |i: usize| out.iter().map(|o| ((i % w) as f32 - (o % w) as f32).hypot((i / w) as f32 - (o / w) as f32)).fold(f32::MAX, f32::min);
        depth(&on, w, h).iter().enumerate().for_each(|(i, d)| assert!((d - near(i)).abs() < 1e-3, "{i}: {d} {}", near(i)));
        assert!(depth(&[true; 6], 3, 2).iter().all(|d| *d == f32::MAX));
    }

    #[test]
    fn object_disappears_and_the_rest_stays() {
        let clean = scene(900, 600);
        let mut p = clean.clone();
        let s = post(&mut p);
        let with = p.clone();
        let bad = far(&p, &clean);
        apply(&mut p, 1, std::slice::from_ref(&s), 1);
        let good = far(&p, &clean);
        assert!(good < 14.0 && good * 4.0 < bad, "before {bad}, after {good}");
        let red = p.px.iter().filter(|c| c.r() > 150 && c.g() < 70).count();
        assert_eq!(red, 0, "something of the post is left");
        // The horizon stayed in place and nothing changed outside the painted-over place.
        assert!(p.px[280 * 900 + 450].b() > 150 && p.px[320 * 900 + 450].b() < 90);
        for (i, (a, b)) in p.px.iter().zip(&with.px).enumerate() {
            let (x, y) = (i % 900, i / 900);
            assert!(a == b || ((410..490).contains(&x) && (170..430).contains(&y)), "{x} {y}");
        }
        // The single source for Lightroom lies outside the healed place.
        let d = source(&with, 1, &s, 1).unwrap();
        assert!(d[0].abs() > 0.04 || d[1].abs() > 0.3, "{d:?}");
    }

    #[test]
    fn same_result_at_other_sizes_and_turns() {
        let mut p = scene(1800, 1200);
        let s = post(&mut p);
        let (mut big, mut small) = (p.clone(), p.shrunk(900));
        apply(&mut big, 1, std::slice::from_ref(&s), 2);
        apply(&mut small, 1, std::slice::from_ref(&s), 2);
        assert!(far(&big.shrunk(900), &small) < 9.0, "{}", far(&big.shrunk(900), &small));
        for o in [3, 6, 8] {
            let mut t = p.clone().oriented(o);
            apply(&mut t, o, std::slice::from_ref(&s), 3);
            let red = t.px.iter().filter(|c| c.r() > 150 && c.g() < 70).count();
            assert_eq!(red, 0, "orientation {o}");
        }
    }

    #[test]
    fn healing_matches_colour_and_cloning_copies() {
        // The source is 40 darker; healing adapts it, cloning does not.
        let px = (0..300 * 200).map(|i| Color32::from_gray(if i % 300 < 150 { 100 } else { 140 } + (i % 7) as u8)).collect();
        let mut p = Pixels { size: [300, 200], px };
        for y in 95..105 {
            for x in 215..225 {
                p.px[y * 300 + x] = Color32::BLACK;
            }
        }
        let mut s = Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[220.0 / 300.0, 0.5, 0.035, 1.0]] });
        s.shift = [-0.4, 0.0];
        let at = |p: &Pixels| p.px[100 * 300 + 220].r();
        for (kind, from, to) in [(Kind::Heal, 136, 150), (Kind::Clone, 98, 108)] {
            s.kind = kind;
            let mut q = p.clone();
            apply(&mut q, 1, std::slice::from_ref(&s), 4);
            assert!((from..to).contains(&at(&q)), "{kind:?} {}", at(&q));
        }
        s.kind = Kind::Other;
        let mut q = p.clone();
        apply(&mut q, 1, std::slice::from_ref(&s), 4);
        assert!(q.px == p.px);
    }

    #[test]
    fn circles_cover_an_object() {
        let (w, h) = (200, 120);
        // A body with a thin arm.
        let on: Vec<bool> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                (x - 60.0).hypot(y - 60.0) < 30.0 || ((60.0..150.0).contains(&x) && (58.0..62.0).contains(&y))
            })
            .collect();
        let c = cover(&on, w, h, 1.0);
        assert!(c.len() < 250, "{}", c.len());
        let covered = |i: usize| c.iter().any(|[x, y, r]| ((i % w) as f32 + 0.5 - x).hypot((i / w) as f32 + 0.5 - y) <= *r);
        assert!((0..w * h).all(|i| !on[i] || covered(i)));
        let extra = (0..w * h).filter(|i| !on[*i] && covered(*i)).count();
        assert!(extra < on.iter().filter(|o| **o).count() / 5, "{extra}");
        assert!(cover(&[true; 100], 10, 10, 1.0).is_empty(), "the whole photo is not an object");
    }

    #[test]
    fn thing_moves_and_its_place_is_filled() {
        let clean = scene(400, 300);
        let mut p = clean.clone();
        for (i, c) in p.px.iter_mut().enumerate() {
            if ((i % 400) as f32 - 100.0).hypot((i / 400) as f32 - 150.0) < 14.0 {
                *c = Color32::from_rgb(250, 20, 20);
            }
        }
        let red = |p: &Pixels, x: usize, y: usize| {
            let c = p.px[y * 400 + x];
            c.r() as i32 - c.g() as i32 > 110
        };
        let s = Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[0.25, 0.5, 18.0 / 400.0, 1.0]] });
        // Far away, and so near that the old and the new place overlap.
        for (dx, keep) in [(0.4f32, false), (0.05, false), (0.4, true)] {
            let mut spots = vec![s.clone()];
            let at = relocate(&mut spots, 0, [dx, 0.0], keep);
            assert_eq!((at, spots.len()), if keep { (0, 1) } else { (1, 2) });
            let mut q = p.clone();
            apply(&mut q, 1, &spots, 1);
            let to = 100 + (dx * 400.0) as usize;
            assert!(red(&q, to, 150) && red(&q, to + 10, 150), "the thing is in its new place, {dx}");
            assert_eq!(red(&q, 100 - 12, 150), keep, "{dx}");
        }
    }

    #[test]
    fn variants_differ() {
        let mut p = scene(300, 200);
        let s = post(&mut p);
        let fill = |variant| {
            let mut q = p.clone();
            apply(&mut q, 1, &[Spot { variant, ..s.clone() }], 5);
            q.px
        };
        assert!((1..5).any(|v| fill(v) != fill(0)));
        assert!(!Spot::same_fill(&s, &Spot { variant: 1, ..s.clone() }));
    }

    /// `PHOTO=<file> AT=0.5,0.6 OUT=<folder> cargo test --release object_in -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn object_in_a_real_photo() {
        let get = |n: &str| std::env::var(n).unwrap();
        let path = PathBuf::from(get("PHOTO"));
        let i = crate::scan::make_item(path.clone(), 1, 1, 1, 1, false).unwrap();
        let d = crate::decode::system(&i, 2400, None, &|| true).unwrap();
        let at: Vec<f32> = get("AT").split(',').map(|v| v.parse().unwrap()).collect();
        let t = std::time::Instant::now();
        let s = object(&d.px, d.turn, crate::edit::unturned(d.turn, [at[0], at[1]]), EDGE).expect("an object");
        println!("the better fill: {}", model::ready());
        println!("object in {:.0?}, {} circles", t.elapsed(), s.dabs.len());
        let save = |name: &str, spots: &[Spot]| {
            let mut q = d.px.clone();
            let t = std::time::Instant::now();
            apply(&mut q, d.turn, spots, 1);
            println!("{name} in {:.0?}", t.elapsed());
            let t = std::time::Instant::now();
            apply(&mut d.px.clone(), d.turn, spots, 1);
            println!("   again in {:.0?}", t.elapsed());
            assert!(crate::mac::save_edited(&q, &path, &PathBuf::from(get("OUT")).join(format!("{name}.jpg"))));
        };
        save("before", &[]);
        save("removed", &[Spot::best(s.clone())]);
        let other = Spot::best(s.clone());
        // The whole size, from a copy, since the result is saved next to it.
        let copy = PathBuf::from(get("OUT")).join(path.file_name().unwrap());
        std::fs::copy(&path, &copy).unwrap();
        let t = std::time::Instant::now();
        let whole = crate::scan::make_item(copy, 1, 1, 1, 1, false).unwrap();
        let look = crate::edit::Look { spots: std::sync::Arc::new(vec![other.clone()]), ..Default::default() };
        println!("{:?} in {:.0?}", crate::export::export(&whole, &look, &Default::default()), t.elapsed());
        save("variant", &[Spot { variant: other.another(), ..other }]);
        let mut moved = vec![Spot::best(s)];
        relocate(&mut moved, 0, [0.0, 0.22], false);
        save("moved", &moved);
        moved[1].kind = Kind::Clone;
        save("cloned", &moved);
    }

    #[test]
    fn odd_places_do_not_crash() {
        let p = scene(120, 80);
        for dab in [[0.0, 0.0, 0.05, 0.5], [1.0, 1.0, 0.2, 0.5], [0.5, 0.5, 2.0, 0.5], [3.0, -2.0, 0.1, 0.5], [0.5, 0.5, 0.0001, 0.5]] {
            for kind in [Kind::Smart, Kind::Heal, Kind::Clone] {
                let mut s = Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![dab] });
                s.kind = kind;
                let mut q = p.clone();
                apply(&mut q, 6, std::slice::from_ref(&s), 5);
                let _ = source(&p, 1, &s, 5);
            }
        }
        let mut tiny = scene(6, 5);
        apply(&mut tiny, 1, &[Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[0.5, 0.5, 0.2, 0.5]] })], 6);
    }

    /// Measurement: `cargo test --release remove_speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn remove_speed() {
        for (w, h) in [(400, 267), (3456, 2304), (6240, 4160)] {
            let mut p = scene(w, h);
            let s = post(&mut p);
            for again in ["first time", "second time"] {
                let mut q = p.clone();
                let t = std::time::Instant::now();
                apply(&mut q, 1, std::slice::from_ref(&s), w as u64);
                println!("{w}×{h} {again}: {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
            }
        }
    }
}
