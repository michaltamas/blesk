//! Adjusting a selected color: the eyedropper takes a color from the photo and only what resembles it
//! changes. The values are the same as Lightroom's point colors (Point Color).

use crate::mask::Stroke;
use std::sync::{Arc, Mutex};

/// Lightroom does not accept more selected colors than this.
pub const MOST: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Swatch {
    /// The selected color: hue 0 to 6, saturation and value (linear) in the ProPhoto space.
    pub at: [f32; 3],
    /// Shift of hue, saturation and luminance, −1 to 1.
    pub shift: [f32; 3],
    /// Overall width of the selection, 0 to 1.
    pub range: f32,
    /// Ranges: outer, inner, inner and outer edge.
    pub hue: [f32; 4],
    pub sat: [f32; 4],
    pub lum: [f32; 4],
    /// Evens out (negative) or spreads apart (positive) similar colors.
    pub variance: f32,
}

type Rgb = [f32; 3];

fn linear(e: f32) -> f32 {
    if e <= 0.04045 { e / 12.92 } else { ((e + 0.055) / 1.055).powf(2.4) }
}

fn encoded(l: f32) -> f32 {
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

fn times(m: &[[f32; 3]; 3], v: Rgb) -> Rgb {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Display P3 (D65) to ProPhoto (D50) and back.
const WIDE: [[f32; 3]; 3] =
    [[0.631_691, 0.213_928, 0.154_381], [0.083_204, 0.885_858, 0.030_938], [-0.001_273, 0.050_755, 0.950_518]];
const BACK: [[f32; 3]; 3] =
    [[1.632_564, -0.379_769, -0.252_796], [-0.153_702, 1.166_713, -0.013_011], [0.010_393, -0.062_808, 1.052_415]];

/// Hue, saturation and value of a screen color.
pub fn hsv(c: Rgb) -> [f32; 3] {
    let c = times(&WIDE, c.map(|v| linear(v.clamp(0.0, 1.0)))).map(|v| v.max(0.0));
    let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let d = max - min;
    if d <= 1e-6 {
        return [0.0, 0.0, max];
    }
    let h = if max == c[0] {
        (c[1] - c[2]) / d
    } else if max == c[1] {
        2.0 + (c[2] - c[0]) / d
    } else {
        4.0 + (c[0] - c[1]) / d
    };
    [h.rem_euclid(6.0), d / max, max]
}

pub fn from_hsv([h, s, v]: [f32; 3]) -> Rgb {
    let k = |n: f32| {
        let t = (n + h).rem_euclid(6.0);
        v - v * s * t.min(4.0 - t).clamp(0.0, 1.0)
    };
    times(&BACK, [k(5.0), k(3.0), k(1.0)]).map(|v| encoded(v.clamp(0.0, 1.0)))
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn between(x: f32, [a, b, c, d]: [f32; 4]) -> f32 {
    let up = if x >= b { 1.0 } else { smooth((x - a) / (b - a).max(1e-4)) };
    let down = if x <= c { 1.0 } else { smooth((d - x) / (d - c).max(1e-4)) };
    up * down
}

/// Half of the hue window in sixths of the circle at medium selection width.
const WINDOW: f32 = 0.72 * 3.0 / std::f32::consts::PI;
const SOFT: f32 = 0.73;
const FULL: f32 = 0.18;

/// Shift on the hue circle from `from` to `to` the shorter way.
fn turn(from: f32, to: f32) -> f32 {
    (to - from + 3.0).rem_euclid(6.0) - 3.0
}

impl Swatch {
    /// A color from the photo. Gray or almost black cannot be selected, it has no hue.
    pub fn new(c: Rgb) -> Option<Self> {
        let at = hsv(c);
        let light = encoded(at[2]);
        if at[1] < 0.058 || light < 0.06 {
            return None;
        }
        let around = |v: f32| [v - SOFT, v - FULL, v + FULL, v + SOFT].map(|v| v.clamp(0.0, 1.0));
        Some(Self {
            at: [at[0].min(5.9999), at[1], at[2].min(1.0)],
            shift: [0.0; 3],
            range: 0.5,
            hue: [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0],
            sat: around(at[1]),
            lum: around(light),
            variance: 0.0,
        })
    }

    pub fn color(&self) -> Rgb {
        from_hsv(self.at)
    }

    /// What the sliders turn the selected color into.
    pub fn result(&self) -> Rgb {
        from_hsv(self.apply(self.at))
    }

    pub fn idle(&self) -> bool {
        self.shift == [0.0; 3] && self.variance == 0.0
    }

    /// How much a color resembles the selected one, 0 to 1.
    pub fn weight(&self, [h, s, v]: [f32; 3]) -> f32 {
        let r = 0.5 - self.range;
        let k = |low: f32, high: f32| 2f32.powf(r * if r > 0.0 { low } else { high });
        let dh = turn(self.at[0], h) * k(2.4, 2.0);
        let a = between(0.5 + dh / (2.0 * WINDOW), self.hue);
        if a <= 0.0 {
            return 0.0;
        }
        let s2 = self.at[1] + (s - self.at[1]) * k(3.0, 0.6);
        let own = encoded(self.at[2]);
        let l2 = own + (encoded(v) - own) * k(2.0, 0.6);
        // At the far end of a range there is no point in losing what lies even further out.
        a * between(s2.clamp(0.0, 1.0), self.sat) * between(l2.clamp(0.0, 1.0), self.lum) * smooth(s / 0.058)
    }

    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let w = self.weight(c);
        if w <= 0.0 {
            return c;
        }
        let [mut h, mut s, mut v] = c;
        if self.variance != 0.0 {
            h += turn(self.at[0], h) * self.variance * w;
            let own = encoded(self.at[2]);
            s = self.at[1] + (s - self.at[1]) * 2f32.powf(0.79 * self.variance * w);
            v = linear((own + (encoded(v) - own) * 2f32.powf(0.21 * self.variance * w)).clamp(0.0, 1.0));
        }
        let [dh, ds, dv] = self.shift.map(|x| x * w);
        h += dh * 35.0 / 60.0;
        s *= if ds >= 0.0 { 1.0 + 0.9 * ds } else { 1.0 / (1.0 - 0.9 * ds) };
        if self.shift[1] <= -0.995 {
            // All the way to the left the color disappears completely.
            s *= 1.0 - w;
        }
        let a = dv.abs();
        v *= 2f32.powf((1.39 * a - 0.24 * a * a) * dv.signum());
        [h.rem_euclid(6.0), s.clamp(0.0, 1.0), v]
    }

    /// How far on the hue circle (0 to 6) the selection reaches: outer, two inner and outer edge.
    pub fn span(&self) -> [f32; 4] {
        let r = 0.5 - self.range;
        let k = 2f32.powf(r * if r > 0.0 { 2.4 } else { 2.0 });
        self.hue.map(|h| self.at[0] + ((h - 0.5) * 2.0 * WINDOW / k).clamp(-3.0, 3.0))
    }

    /// Width of the hue selection (0 to 1) and its smoothness.
    pub fn hue_span(&self) -> [f32; 2] {
        let w = (self.hue[3] - self.hue[0]).clamp(0.01, 1.0);
        [w, (1.0 - (self.hue[2] - self.hue[1]) / w).clamp(0.0, 1.0)]
    }

    pub fn set_hue_span(&mut self, [w, soft]: [f32; 2]) {
        let w = w.clamp(0.05, 1.0);
        let inner = (w * (1.0 - soft)).max(0.01);
        self.hue = [0.5 - w * 0.5, 0.5 - inner * 0.5, 0.5 + inner * 0.5, 0.5 + w * 0.5];
    }
}

const N: usize = 40;

/// Table of changes for the whole color cube; computing every pixel of the photo separately would be slow.
pub struct Cube(Vec<Rgb>);

impl Cube {
    fn new(all: &[Swatch]) -> Self {
        Self::made(|c| {
            let from = hsv(c);
            let to = all.iter().fold(from, |c, s| s.apply(c));
            if to == from { c } else { from_hsv(to) }
        })
    }

    /// A table of any change of colors.
    pub fn made(change: impl Fn(Rgb) -> Rgb) -> Self {
        let at = |i: usize| i as f32 / (N - 1) as f32;
        let mut v = Vec::with_capacity(N * N * N);
        for b in 0..N {
            for g in 0..N {
                for r in 0..N {
                    let c = [at(r), at(g), at(b)];
                    let n = change(c);
                    v.push(std::array::from_fn(|i| n[i] - c[i]));
                }
            }
        }
        Self(v)
    }

    /// Last used tables: they are not rebuilt while browsing or dragging other sliders.
    pub fn of(all: &Arc<Vec<Swatch>>) -> Option<Arc<Cube>> {
        type Kept = (Arc<Vec<Swatch>>, Arc<Cube>);
        static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
        if all.iter().all(Swatch::idle) {
            return None;
        }
        if let Some(c) = KEPT.lock().ok().and_then(|k| k.iter().find(|k| k.0 == *all).map(|k| k.1.clone())) {
            return Some(c);
        }
        let c = Arc::new(Self::new(all));
        if let Ok(mut k) = KEPT.lock() {
            if k.len() >= 8 {
                k.remove(0);
            }
            k.push((all.clone(), c.clone()));
        }
        Some(c)
    }

    #[inline]
    pub fn apply(&self, c: Rgb) -> Rgb {
        let p = c.map(|v| v.clamp(0.0, 1.0) * (N - 1) as f32);
        let i = p.map(|v| (v as usize).min(N - 2));
        let f: Rgb = std::array::from_fn(|k| p[k] - i[k] as f32);
        let at = |r: usize, g: usize, b: usize| &self.0[((i[2] + b) * N + i[1] + g) * N + i[0] + r];
        std::array::from_fn(|k| {
            let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let side = |b: usize| {
                mix(mix(at(0, 0, b)[k], at(1, 0, b)[k], f[0]), mix(at(0, 1, b)[k], at(1, 1, b)[k], f[0]), f[1])
            };
            c[k] + mix(side(0), side(1), f[2])
        })
    }
}

/// Turns a selection map (0 to 1) into a brush stroke that covers it. Such a mask can be further painted
/// and erased, and Lightroom understands it too. `None` if nothing is selected.
pub fn painted(map: &[f32], w: usize, h: usize) -> Option<Stroke> {
    let long = w.max(h) as f32;
    let mut soft = map.to_vec();
    for _ in 0..6 {
        // Blurring drops isolated points, which would make far too many tiny dabs.
        soft = blurred(&soft, w, h);
        let dabs = cover(&soft, w, h);
        if dabs.is_empty() {
            return None;
        }
        if dabs.len() <= 6000 {
            let six = |v: f32| (v * 1e6).round() / 1e6;
            let dabs = dabs
                .into_iter()
                .map(|[x, y, r]| [six(x / w as f32), six(y / h as f32), six(r / long), 0.6])
                .collect();
            return Some(Stroke { value: 1.0, flow: 1.0, dabs });
        }
    }
    None
}

fn blurred(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(v.len());
    for y in 0..h {
        for x in 0..w {
            let (mut s, mut n) = (0.0, 0.0);
            for yy in y.saturating_sub(1)..(y + 2).min(h) {
                for p in &v[yy * w + x.saturating_sub(1)..yy * w + (x + 2).min(w)] {
                    s += p;
                    n += 1.0;
                }
            }
            out.push(s / n);
        }
    }
    out
}

/// Circles that together cover the selected points: large ones first, smaller ones fill the gaps.
fn cover(map: &[f32], w: usize, h: usize) -> Vec<[f32; 3]> {
    // Distance from the edge of the selection; beyond the photo edge the selection goes on, as it were.
    let mut d: Vec<f32> = map.iter().map(|v| if *v >= 0.5 { 1e6 } else { 0.0 }).collect();
    let near = |d: &mut Vec<f32>, i: usize, x: usize, y: usize, s: i32| {
        for (dx, dy, k) in [(-s, 0, 1.0), (0, -s, 1.0), (-s, -s, 1.414), (s, -s, 1.414)] {
            let (qx, qy) = (x as i32 + dx, y as i32 + dy);
            if (0..w as i32).contains(&qx) && (0..h as i32).contains(&qy) {
                d[i] = d[i].min(d[qy as usize * w + qx as usize] + k);
            }
        }
    };
    for i in 0..w * h {
        near(&mut d, i, i % w, i / w, 1);
    }
    for i in (0..w * h).rev() {
        near(&mut d, i, i % w, i / w, -1);
    }
    let most = w.max(h) as f32 * 0.25;
    let mut order: Vec<usize> = (0..w * h).filter(|i| d[*i] > 0.0).collect();
    order.sort_unstable_by(|a, b| d[*b].total_cmp(&d[*a]).then(a.cmp(b)));
    let mut done = vec![false; w * h];
    let mut out = Vec::new();
    for i in order {
        if done[i] {
            continue;
        }
        let (x, y, r) = ((i % w) as f32, (i / w) as f32, d[i].min(most));
        // The soft edge of a dab reaches out a bit, so no holes remain at the joins.
        out.push([x + 0.5, y + 0.5, r + 0.9]);
        let own = (r * 0.8).max(0.9);
        let (x0, x1) = ((x - own).max(0.0) as usize, ((x + own) as usize + 1).min(w));
        for yy in (y - own).max(0.0) as usize..((y + own) as usize + 1).min(h) {
            for xx in x0..x1 {
                if (xx as f32 - x).hypot(yy as f32 - y) <= own {
                    done[yy * w + xx] = true;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::{Area, Local, Weight};

    const RED: Rgb = [0.8, 0.25, 0.2];
    const BLUE: Rgb = [0.2, 0.35, 0.8];

    #[test]
    fn colors_there_and_back() {
        for c in [RED, BLUE, [0.1, 0.6, 0.3], [0.9, 0.85, 0.4], [0.5, 0.5, 0.5], [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]] {
            let b = from_hsv(hsv(c));
            assert!((0..3).all(|i| (b[i] - c[i]).abs() < 0.004), "{c:?} {b:?}");
        }
        assert!(Swatch::new([0.5, 0.5, 0.5]).is_none() && Swatch::new([0.02, 0.01, 0.01]).is_none());
    }

    #[test]
    fn only_similar_colors_change() {
        let mut s = Swatch::new(RED).unwrap();
        assert!((s.weight(hsv(RED)) - 1.0).abs() < 1e-3 && s.weight(hsv(BLUE)) == 0.0);
        s.shift = [0.0, -1.0, 0.0];
        let cube = Cube::of(&Arc::new(vec![s])).unwrap();
        let gray = cube.apply(RED);
        assert!(gray[0] - gray[1] < 0.06, "{gray:?}");
        assert_eq!(cube.apply(BLUE), BLUE);
        s.shift = [0.0, 0.0, 0.5];
        assert!(Cube::new(&[s]).apply(RED)[0] > RED[0] + 0.05);
        s.shift = [1.0, 0.0, 0.0];
        let c = Cube::new(&[s]).apply(RED);
        assert!(c[1] > RED[1] + 0.1, "red goes towards orange {c:?}");
        assert!(Cube::of(&Arc::new(vec![Swatch::new(RED).unwrap()])).is_none());
        // A narrower selection takes fewer related colors.
        let orange = hsv([0.85, 0.45, 0.2]);
        let wide = s.weight(orange);
        s.range = 0.1;
        assert!(s.weight(orange) < wide);
        s.set_hue_span([0.5, 0.4]);
        let v = s.hue_span();
        assert!((v[0] - 0.5).abs() < 1e-4 && (v[1] - 0.4).abs() < 1e-3);
    }

    #[test]
    fn mask_from_selection() {
        let (w, h) = (300, 200);
        let inside = |x: usize, y: usize| (60..200).contains(&x) && (40..150).contains(&y) || (x as f32 - 250.0).hypot(y as f32 - 60.0) < 20.0;
        let map: Vec<f32> = (0..w * h).map(|i| if inside(i % w, i / w) { 1.0 } else { 0.0 }).collect();
        let s = painted(&map, w, h).unwrap();
        let mask = Weight::new(&Local::new("m".into(), Area::Brush(Arc::new(vec![s]))), [w as f32, h as f32]);
        let bad = (0..w * h)
            .filter(|i| {
                let (x, y) = (i % w, i / w);
                let k = mask.at((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32, 0.5);
                (k > 0.5) != inside(x, y)
            })
            .count();
        assert!(bad * 50 < w * h, "{bad} points do not match");
        assert!(painted(&vec![0.0; w * h], w, h).is_none());
        // Even a very fragmented selection gives a reasonably large mask, or none.
        let noisy: Vec<f32> = (0..w * h).map(|i| if (i * 7919) % 13 < 7 { 1.0 } else { 0.0 }).collect();
        assert!(painted(&noisy, w, h).is_none_or(|s| s.dabs.len() <= 6000));
    }
}
