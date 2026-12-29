//! Removing things from a photo. The painted-over place is assembled from pieces of the surroundings that
//! join onto it best, and colors are evened out smoothly at its edge. Also does Lightroom's one-source heal.

use crate::disk;
use crate::edit::turned;
use crate::mac::Pixels;
use crate::mask::Stroke;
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
        };
        // Until a better one is found, the source is right next to the place.
        let [l, _, right, _] = s.bounds();
        let far = right - l + 2.5 * r;
        s.shift = [if right + far < 1.0 { far } else { -far }, 0.0];
        s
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
            && (a.feather, a.opacity) == (b.feather, b.opacity)
            && (a.kind == Kind::Smart || a.shift == b.shift)
    }

    fn key(&self, salt: u64) -> u64 {
        let mut b = Vec::with_capacity(self.strokes.iter().map(|s| s.dabs.len() * 16).sum());
        for v in self.dabs().flatten() {
            b.extend(((v * 1e6).round() as i32).to_le_bytes());
        }
        // The word only has to stay the same, otherwise finished repairs would be computed again.
        hash(&[b"vypln1", &salt.to_le_bytes(), &b])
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
    fn new(px: &Pixels, file: u16, s: &Spot) -> Option<Self> {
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
        let more = if smart { side.clamp(long * 0.06, long * 0.5) } else { side * 0.1 + 3.0 };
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
            shrink(px, [at[0] + d[0], at[1] + d[1]], size, [ww, wh])
        });
        Some(Self { from, k, w: ww, h: wh, dst, src, hole, cover })
    }

    /// Offsets for every point of the hole; a known replacement is only rescaled to this size.
    fn shifts(&self, s: &Spot, salt: u64) -> Option<Arc<Shifts>> {
        if self.src.is_some() {
            return Some(Arc::new(self.hole.iter().map(|h| h.then_some([0, 0])).collect()));
        }
        let key = s.key(salt);
        if let Some(f) = recall(key).filter(|f| f.w.max(f.h) * 10 >= self.w.max(self.h) * 7) {
            if (f.w, f.h) == (self.w, self.h) {
                return Some(f.at);
            }
            if let Some(at) = self.resized(&f) {
                return Some(Arc::new(at));
            }
        }
        let at = Arc::new(search(&self.dst, &self.hole, self.w, self.h)?);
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
    fn paint(&self, px: &mut Pixels, at: &Shifts, exact: bool, opacity: f32, shift: [i64; 2]) {
        let mut at = at.clone();
        let mut add = if exact { vec![[0.0; 3]; at.len()] } else { self.blend(&at) };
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
                    let s = px.px[sy.clamp(0, h as i64 - 1) as usize * w + sx.clamp(0, w as i64 - 1) as usize];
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

/// Repairs the photo at all places. `file` is the orientation the pixels are stored with in memory,
/// `salt` tells photos apart, so that identically drawn places do not mix up their replacements.
pub fn apply(px: &mut Pixels, file: u16, spots: &[Spot], salt: u64) {
    for s in spots.iter().filter(|s| s.kind != Kind::Other) {
        let Some(w) = Work::new(px, file, s) else { continue };
        let Some(at) = w.shifts(s, salt) else { continue };
        let shift = if s.kind == Kind::Smart { [0, 0] } else { shift_px(s, file, px.size) };
        w.paint(px, &at, s.kind == Kind::Clone, s.opacity, shift);
    }
}

/// The best single source for a place, in fractions of the unrotated photo. `px` is the photo before healing.
pub fn source(px: &Pixels, file: u16, s: &Spot, salt: u64) -> Option<[f32; 2]> {
    let w = Work::new(px, file, s)?;
    let d = w.single(&*w.shifts(s, salt)?)?;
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
        Level { w, h, px, hole }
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
fn search(px: &[Rgb], hole: &[bool], w: usize, h: usize) -> Option<Shifts> {
    let mut levels = vec![Level { w, h, px: px.to_vec(), hole: hole.to_vec() }];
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
    let mut rnd = Random(0x9E37_79B9_7F4A_7C15);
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
