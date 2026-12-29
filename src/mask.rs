//! Local adjustments: a part of the photo selected by a brush, gradient, circle or luminance range,
//! and sliders that apply only to it. The data has the same shape as in Lightroom.

use crate::edit::Look;
use std::sync::{Arc, Mutex};

/// One brush stroke. Dabs have a position (0 to 1 in the unrotated photo), a radius as a fraction of the
/// longer side and an edge hardness.
#[derive(Clone, PartialEq, Debug)]
pub struct Stroke {
    /// 1 adds, 0 erases.
    pub value: f32,
    pub flow: f32,
    pub dabs: Vec<[f32; 4]>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Area {
    /// Gradient: no effect at `zero`, full effect at `full`.
    Line { zero: [f32; 2], full: [f32; 2] },
    /// Ellipse inscribed in a rectangle (left, top, right, bottom), rotated, with a soft edge.
    Round { rect: [f32; 4], angle: f32, feather: f32 },
    Brush(Arc<Vec<Stroke>>),
    /// Luminance range: rises from the first value, full effect between the middle ones, falls to the last.
    Light([f32; 4]),
}

/// Areas are combined one after another: `value` 1 adds, 0 subtracts.
#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    pub area: Area,
    pub inverted: bool,
    pub value: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Local {
    pub name: String,
    pub on: bool,
    pub amount: f32,
    pub parts: Vec<Part>,
    /// Sliders for the selected part; they are added to those for the whole photo.
    pub look: Sliders,
    /// Position in the file, if the mask already existed.
    pub origin: Option<usize>,
    /// Blesk cannot draw it (a sky selection, for example). It stays untouched in the file.
    pub foreign: bool,
    /// Older Lightroom format from before version 11: it is shown, but not changed.
    pub old: bool,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Sliders {
    /// In exposure stops, −4 to 4.
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub temperature: f32,
    pub tint: f32,
    /// In degrees, −180 to 180.
    pub hue: f32,
    pub saturation: f32,
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    /// Color cast: hue in degrees and saturation.
    pub toning: [f32; 2],
}

impl Local {
    pub fn new(name: String, area: Area) -> Self {
        Self {
            name,
            on: true,
            amount: 1.0,
            parts: vec![Part { area, inverted: false, value: 1.0 }],
            look: Sliders::default(),
            origin: None,
            foreign: false,
            old: false,
        }
    }

    pub fn acts(&self) -> bool {
        self.on && !self.foreign && self.amount != 0.0 && !self.parts.is_empty() && self.look != Sliders::default()
    }

    /// The settings the photo has where the mask is at full effect.
    pub fn over(&self, all: &Look) -> Look {
        let (s, k) = (&self.look, self.amount);
        let add = |a: f32, b: f32| (a + b * k).clamp(-1.0, 1.0);
        Look {
            exposure: all.exposure + s.exposure * k,
            contrast: add(all.contrast, s.contrast),
            highlights: add(all.highlights, s.highlights),
            shadows: add(all.shadows, s.shadows),
            whites: add(all.whites, s.whites),
            blacks: add(all.blacks, s.blacks),
            temperature: add(all.temperature, s.temperature),
            tint: add(all.tint, s.tint),
            hue: all.hue + s.hue * k,
            saturation: add(all.saturation, s.saturation),
            texture: add(all.texture, s.texture),
            clarity: add(all.clarity, s.clarity),
            dehaze: add(all.dehaze, s.dehaze),
            toning: [s.toning[0], s.toning[1] * k],
            locals: Arc::default(),
            ..all.clone()
        }
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Painted strokes as a coverage map.
struct Drawn {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

/// Longer side of the stroke map; brush edges are soft anyway.
const MAP: f32 = 900.0;

fn draw(strokes: &[Stroke], size: [f32; 2]) -> Drawn {
    let k = MAP / size[0].max(size[1]);
    let (w, h) = (((size[0] * k) as usize).max(1), ((size[1] * k) as usize).max(1));
    let mut out = vec![0.0f32; w * h];
    let mut one = vec![0.0f32; w * h];
    for s in strokes {
        // Only the rectangle the stroke touched is redrawn.
        let mut hit = [w, h, 0, 0];
        for [x, y, r, hard] in &s.dabs {
            let (cx, cy, r) = (x * w as f32, y * h as f32, (r * MAP).max(0.6));
            let span = |c: f32, n: usize| (((c - r).floor().max(0.0)) as usize, ((c + r).ceil().max(0.0) as usize).min(n));
            let ((x0, x1), (y0, y1)) = (span(cx, w), span(cy, h));
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            hit = [hit[0].min(x0), hit[1].min(y0), hit[2].max(x1), hit[3].max(y1)];
            let edge = (1.0 - hard).max(0.03);
            for py in y0..y1 {
                let dy = (py as f32 + 0.5 - cy) / r;
                for px in x0..x1 {
                    let dx = (px as f32 + 0.5 - cx) / r;
                    let d2 = dx * dx + dy * dy;
                    if d2 < 1.0 {
                        let a = smooth((1.0 - d2.sqrt()) / edge) * s.flow;
                        let v = &mut one[py * w + px];
                        *v += a * (1.0 - *v);
                    }
                }
            }
        }
        for y in hit[1]..hit[3].max(hit[1]) {
            for i in y * w + hit[0]..y * w + hit[2].max(hit[0]) {
                out[i] += (s.value - out[i]) * one[i];
                one[i] = 0.0;
            }
        }
    }
    Drawn { w, h, v: out }
}

/// Maps of the latest brushes: they are not redrawn while sliders are dragged.
fn drawn(strokes: &Arc<Vec<Stroke>>, size: [f32; 2]) -> Arc<Drawn> {
    type Kept = (Arc<Vec<Stroke>>, [f32; 2], Arc<Drawn>);
    static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
    let shape = [size[0] / size[1], 1.0];
    let find = |k: &Vec<Kept>| k.iter().find(|k| Arc::ptr_eq(&k.0, strokes) && k.1 == shape).map(|k| k.2.clone());
    if let Some(d) = KEPT.lock().ok().and_then(|k| find(&k)) {
        return d;
    }
    let d = Arc::new(draw(strokes, size));
    if let Ok(mut k) = KEPT.lock() {
        if k.len() >= 12 {
            k.remove(0);
        }
        k.push((strokes.clone(), shape, d.clone()));
    }
    d
}

impl Drawn {
    fn at(&self, u: f32, v: f32) -> f32 {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let g = |x: usize, y: usize| self.v[y * self.w + x];
        let top = g(x0, y0) + (g(x1, y0) - g(x0, y0)) * fx;
        let low = g(x0, y1) + (g(x1, y1) - g(x0, y1)) * fx;
        top + (low - top) * fy
    }
}

enum Form {
    Line { from: [f32; 2], dir: [f32; 2] },
    Round { mid: [f32; 2], x: [f32; 2], y: [f32; 2], feather: f32 },
    Brush(Arc<Drawn>),
    Light([f32; 4]),
}

/// A mask prepared for point-by-point computation.
pub struct Weight {
    parts: Vec<(Form, bool, f32)>,
    size: [f32; 2],
}

impl Weight {
    /// `size` is the size of the unrotated photo.
    pub fn new(l: &Local, size: [f32; 2]) -> Self {
        let form = |a: &Area| match a {
            Area::Line { zero, full } => {
                let d = [(full[0] - zero[0]) * size[0], (full[1] - zero[1]) * size[1]];
                let n = (d[0] * d[0] + d[1] * d[1]).max(1e-6);
                Form::Line { from: [zero[0] * size[0], zero[1] * size[1]], dir: [d[0] / n, d[1] / n] }
            }
            Area::Round { rect: [l, t, r, b], angle, feather } => {
                let (s, c) = angle.to_radians().sin_cos();
                let half = [((r - l) * size[0] * 0.5).abs().max(1e-3), ((b - t) * size[1] * 0.5).abs().max(1e-3)];
                Form::Round {
                    mid: [(l + r) * 0.5 * size[0], (t + b) * 0.5 * size[1]],
                    x: [c / half[0], s / half[0]],
                    y: [-s / half[1], c / half[1]],
                    feather: feather.clamp(0.01, 1.0),
                }
            }
            Area::Brush(s) => Form::Brush(drawn(s, size)),
            Area::Light(r) => Form::Light(*r),
        };
        Self { parts: l.parts.iter().map(|p| (form(&p.area), p.inverted, p.value)).collect(), size }
    }

    /// How strongly the mask acts at a place (0 to 1) of the unrotated photo with luminance `light`.
    pub fn at(&self, u: f32, v: f32, light: f32) -> f32 {
        let (x, y) = (u * self.size[0], v * self.size[1]);
        let mut out = 0.0;
        for (form, inverted, value) in &self.parts {
            let a = match form {
                Form::Line { from, dir } => smooth((x - from[0]) * dir[0] + (y - from[1]) * dir[1]),
                Form::Round { mid, x: ax, y: ay, feather } => {
                    let d = [x - mid[0], y - mid[1]];
                    let (p, q) = (d[0] * ax[0] + d[1] * ax[1], d[0] * ay[0] + d[1] * ay[1]);
                    smooth((1.0 - (p * p + q * q).sqrt()) / feather)
                }
                Form::Brush(d) => d.at(u, v),
                Form::Light([a, b, c, d]) => {
                    let up = if light >= *b { 1.0 } else { smooth((light - a) / (b - a).max(1e-4)) };
                    let down = if light <= *c { 1.0 } else { smooth((d - light) / (d - c).max(1e-4)) };
                    up * down
                }
            };
            let a = if *inverted { 1.0 - a } else { a };
            // One rule for adding, subtracting and intersecting, the way Lightroom writes it.
            out += (value - out) * a;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f32; 2] = [600.0, 400.0];

    fn weight(parts: Vec<Part>) -> Weight {
        let mut l = Local::new("m".into(), Area::Light([0.0, 0.0, 1.0, 1.0]));
        l.parts = parts;
        Weight::new(&l, SIZE)
    }

    fn part(area: Area, inverted: bool, value: f32) -> Part {
        Part { area, inverted, value }
    }

    #[test]
    fn shapes() {
        let line = || Area::Line { zero: [0.5, 0.8], full: [0.5, 0.2] };
        let w = weight(vec![part(line(), false, 1.0)]);
        assert!(w.at(0.1, 0.1, 0.5) == 1.0 && w.at(0.9, 0.9, 0.5) == 0.0 && (w.at(0.3, 0.5, 0.5) - 0.5).abs() < 1e-3);
        let round = |feather| Area::Round { rect: [0.4, 0.3, 0.6, 0.7], angle: 0.0, feather };
        let w = weight(vec![part(round(0.5), false, 1.0)]);
        assert!(w.at(0.5, 0.5, 0.0) == 1.0 && w.at(0.61, 0.5, 0.0) == 0.0);
        let turned = weight(vec![part(Area::Round { rect: [0.2, 0.4, 0.8, 0.6], angle: 90.0, feather: 0.1 }, false, 1.0)]);
        assert!(turned.at(0.5, 0.8, 0.0) > 0.9 && turned.at(0.7, 0.5, 0.0) == 0.0, "rotated by 90° it stands upright");
        let w = weight(vec![part(Area::Light([0.6, 0.8, 1.0, 1.0]), false, 1.0)]);
        assert!(w.at(0.1, 0.1, 1.0) == 1.0 && w.at(0.1, 0.1, 0.5) == 0.0 && w.at(0.1, 0.1, 0.7) > 0.3);
        let stroke = |value, x| Stroke { value, flow: 1.0, dabs: vec![[x, 0.5, 0.1, 0.5]] };
        let s = Arc::new(vec![stroke(1.0, 0.3), stroke(1.0, 0.7), stroke(0.0, 0.7)]);
        let w = weight(vec![part(Area::Brush(s), false, 1.0)]);
        assert!(w.at(0.3, 0.5, 0.0) > 0.99 && w.at(0.7, 0.5, 0.0) < 0.01 && w.at(0.5, 0.5, 0.0) == 0.0);
        // The radius is a fraction of the longer side vertically too.
        assert!(w.at(0.3, 0.63, 0.0) > 0.0 && w.at(0.3, 0.68, 0.0) == 0.0);
    }

    #[test]
    fn combining() {
        let left = || Area::Line { zero: [0.51, 0.5], full: [0.49, 0.5] };
        let top = || Area::Line { zero: [0.5, 0.51], full: [0.5, 0.49] };
        let corners = |w: &Weight| [(0.2, 0.2), (0.8, 0.2), (0.2, 0.8), (0.8, 0.8)].map(|(u, v)| w.at(u, v, 0.0).round() as u8);
        assert_eq!(corners(&weight(vec![part(left(), false, 1.0), part(top(), false, 1.0)])), [1, 1, 1, 0], "union");
        assert_eq!(corners(&weight(vec![part(left(), false, 1.0), part(top(), false, 0.0)])), [0, 0, 1, 0], "difference");
        assert_eq!(corners(&weight(vec![part(left(), false, 1.0), part(top(), true, 0.0)])), [1, 0, 0, 0], "intersection");
    }
}
