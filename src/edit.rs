//! Photo adjustments with sliders, crop and rotation, like the ones Lightroom has.
//! Files are not changed here; the math is our own and only approximates Lightroom's result.

use crate::mac::Pixels;
use crate::color::{self, Cube, Swatch};
use crate::detail::{Fine, Grain};
use crate::film::{self, Film, Match};
use crate::mask::{Local, Weight};
use crate::retouch::Spot;
use eframe::egui::Color32;
use std::sync::Arc;

/// Adjustment settings; all zeros change nothing. Sliders go from −1 to 1 (−100 to 100 in Lightroom).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Look {
    /// In exposure stops (EV), −5 to 5.
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    /// Temperature and tint shift for an ordinary photo.
    pub temperature: f32,
    pub tint: f32,
    /// White balance for RAW: temperature in kelvins and tint. `None` means as shot.
    pub white: Option<[f32; 2]>,
    pub vibrance: f32,
    pub saturation: f32,
    pub vignette: f32,
    /// Shift of all colors in degrees, and a color cast; only local adjustments use them.
    pub hue: f32,
    pub toning: [f32; 2],
    pub locals: Arc<Vec<Local>>,
    pub shape: Shape,
    /// Curves, color bands and color grading; most photos have none.
    pub extra: Option<Arc<Extra>>,
    /// Colors picked with the eyedropper.
    pub colors: Arc<Vec<Swatch>>,
    /// Removed and healed places.
    pub spots: Arc<Vec<Spot>>,
    /// Sharpening, noise and grain. The first two are done on the pixels before all else, see `detail`.
    pub fine: Fine,
    /// The camera's own colors; they too are done on the pixels first.
    pub camera: Option<Arc<Match>>,
    /// A film look over the finished colors.
    pub film: Option<Film>,
}

impl Look {
    /// White balance found by the photo: kelvins and tint for RAW, otherwise both sliders.
    pub fn set_white(&mut self, w: [f32; 2], kelvins: bool) {
        if kelvins {
            self.white = Some(w);
            (self.temperature, self.tint) = (0.0, 0.0);
        } else {
            [self.temperature, self.tint] = w;
        }
    }

    /// Changes curves and colors; when all are neutral, nothing is left that would slow down the math.
    pub fn tweak(&mut self, f: impl FnOnce(&mut Extra)) {
        let mut x = self.extra.as_deref().cloned().unwrap_or_default();
        f(&mut x);
        self.extra = (x != Extra::default()).then(|| Arc::new(x));
    }
}

/// What to mark on the photo.
#[derive(Clone, PartialEq, Debug)]
pub enum Show {
    /// The mask, in red.
    Mask(Local),
    /// The selected color; everything else turns gray.
    Color(Swatch),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Extra {
    pub gray: bool,
    /// Hue, saturation and luminance of eight colors; in black and white, luminance is the gray mix.
    pub bands: [[f32; 8]; 3],
    /// Color grading: shadows, midtones, highlights, global. Each: hue in degrees, saturation, luminance.
    pub grade: [[f32; 3]; 4],
    pub balance: f32,
    /// Curves: master, red, green, blue. Points are from 0 to 1, an empty one changes nothing.
    pub curves: [Vec<[f32; 2]>; 4],
    /// The curve set by sliders: shadows, darks, lights, highlights.
    pub zones: [f32; 4],
    pub splits: [f32; 3],
}

impl Default for Extra {
    fn default() -> Self {
        Self {
            gray: false,
            bands: [[0.0; 8]; 3],
            grade: [[0.0; 3]; 4],
            balance: 0.0,
            curves: Default::default(),
            zones: [0.0; 4],
            splits: [0.25, 0.5, 0.75],
        }
    }
}

/// What has to be known about the photo itself to apply the settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Facts {
    /// The orientation the pixels are already loaded with (EXIF 1 to 8).
    pub orientation: u16,
    /// White balance the photo was shot with.
    pub white: Option<[f32; 2]>,
}

impl Default for Facts {
    fn default() -> Self {
        Self { orientation: 1, white: None }
    }
}

pub const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// Rotation, crop and perspective. The crop applies to the unrotated photo, the way Lightroom writes it:
/// top left and bottom right corner of the crop, which may also be rotated by `angle` degrees.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shape {
    /// Resulting orientation (EXIF 1 to 8); 0 means the one the file has.
    pub orientation: u16,
    pub crop: [f32; 4],
    pub angle: f32,
    pub persp_h: f32,
    pub persp_v: f32,
    pub distortion: f32,
    /// Other perspective transforms: rotation in degrees, scale, sideways shift.
    pub rotate: f32,
    pub scale: f32,
    pub shift: [f32; 2],
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            orientation: 0,
            crop: WHOLE,
            angle: 0.0,
            persp_h: 0.0,
            persp_v: 0.0,
            distortion: 0.0,
            rotate: 0.0,
            scale: 1.0,
            shift: [0.0; 2],
        }
    }
}

/// Where a place (0 to 1) of the unrotated photo ends up after rotating by EXIF.
pub fn turned(o: u16, [u, v]: [f32; 2]) -> [f32; 2] {
    match o {
        2 => [1.0 - u, v],
        3 => [1.0 - u, 1.0 - v],
        4 => [u, 1.0 - v],
        5 => [v, u],
        6 => [1.0 - v, u],
        7 => [1.0 - v, 1.0 - u],
        8 => [v, 1.0 - u],
        _ => [u, v],
    }
}

pub fn unturned(o: u16, p: [f32; 2]) -> [f32; 2] {
    // Turning right and left are inverses of each other, the rest are their own inverses.
    turned(match o { 6 => 8, 8 => 6, o => o }, p)
}

/// Orientation `o` followed by `then`.
pub fn joined(o: u16, then: u16) -> u16 {
    let probe = [[0.1, 0.2], [0.8, 0.3]];
    let same = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-4;
    (1..=8).find(|n| probe.iter().all(|p| same(turned(*n, *p), turned(then, turned(o, *p))))).unwrap_or(1)
}

/// The crop in pixels of the unrotated photo: corner, side directions and their lengths.
struct Frame {
    from: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
    w: f32,
    h: f32,
}

impl Shape {
    fn warped(&self) -> bool {
        let s = Self { orientation: 0, crop: WHOLE, angle: 0.0, ..*self };
        s != Self::default()
    }

    /// The orientation to show when the file itself has `file`.
    pub fn shown(&self, file: u16) -> u16 {
        if self.orientation == 0 { file.max(1) } else { self.orientation }
    }

    /// `size` is the size of the unrotated photo.
    fn frame(&self, size: [f32; 2]) -> Frame {
        let (s, c) = self.angle.to_radians().sin_cos();
        let [l, t, r, b] = self.crop;
        let from = [l * size[0], t * size[1]];
        let d = [(r - l) * size[0], (b - t) * size[1]];
        Frame { from, x: [c, s], y: [-s, c], w: d[0] * c + d[1] * s, h: d[1] * c - d[0] * s }
    }

    /// Size of the result from a photo whose pixels have size `px` and orientation `file`.
    pub fn size(&self, px: [usize; 2], file: u16) -> [usize; 2] {
        let f = self.frame(plain_size(px, file).map(|n| n as f32));
        let side = |n: f32| (n.round() as usize).max(1);
        let s = [side(f.w), side(f.h)];
        if self.shown(file) >= 5 { [s[1], s[0]] } else { s }
    }

    /// The whole photo rotated the same way as the crop, empty corners included: the backdrop for cropping.
    pub fn around(&self, size: [f32; 2]) -> Shape {
        let (s, c) = self.angle.to_radians().sin_cos();
        let (w, h) = (size[0] * c + size[1] * s.abs(), size[1] * c + size[0] * s.abs());
        let d = [w * c - h * s, w * s + h * c];
        let at = |k: f32, i: usize| 0.5 + k * d[i] / size[i];
        Shape { crop: [at(-0.5, 0), at(-0.5, 1), at(0.5, 0), at(0.5, 1)], ..*self }
    }

    /// Where a place of the unrotated photo lies in the resulting image (0 to 1).
    pub fn to_view(&self, p: [f32; 2], size: [f32; 2], file: u16) -> [f32; 2] {
        let v = self.frame(size);
        let d = [p[0] * size[0] - v.from[0], p[1] * size[1] - v.from[1]];
        let at = [(d[0] * v.x[0] + d[1] * v.x[1]) / v.w, (d[0] * v.y[0] + d[1] * v.y[1]) / v.h];
        turned(self.shown(file), at)
    }

    pub fn from_view(&self, p: [f32; 2], size: [f32; 2], file: u16) -> [f32; 2] {
        let v = self.frame(size);
        let [x, y] = unturned(self.shown(file), p);
        let (x, y) = (x * v.w, y * v.h);
        [(v.from[0] + x * v.x[0] + y * v.y[0]) / size[0], (v.from[1] + x * v.x[1] + y * v.y[1]) / size[1]]
    }

    /// Position of the crop in the backdrop from `around`, in fractions of what is on screen.
    pub fn in_view(&self, size: [f32; 2], file: u16) -> [f32; 4] {
        let v = self.around(size);
        let [l, t, r, b] = self.crop;
        let (p, q) = (v.to_view([l, t], size, file), v.to_view([r, b], size, file));
        [p[0].min(q[0]), p[1].min(q[1]), p[0].max(q[0]), p[1].max(q[1])]
    }

    /// A box in the unturned photo the way it is seen when cropping.
    pub fn box_in_view(&self, [l, t, r, b]: [f32; 4], size: [f32; 2], file: u16) -> [f32; 4] {
        let v = self.around(size);
        let all = [[l, t], [r, t], [l, b], [r, b]].map(|p| v.to_view(p, size, file));
        let side = |k: usize| all.iter().fold((f32::MAX, f32::MIN), |(a, z), p| (a.min(p[k]), z.max(p[k])));
        let (x, y) = (side(0), side(1));
        [x.0.max(0.0), y.0.max(0.0), x.1.min(1.0), y.1.min(1.0)]
    }

    pub fn with_view(&self, [l, t, r, b]: [f32; 4], size: [f32; 2], file: u16) -> Shape {
        let v = Shape { orientation: 1, ..self.around(size) };
        let o = self.shown(file);
        let (p, q) = (unturned(o, [l, t]), unturned(o, [r, b]));
        let at = |x: f32, y: f32| v.from_view([x, y], size, 1);
        let (a, z) = (at(p[0].min(q[0]), p[1].min(q[1])), at(p[0].max(q[0]), p[1].max(q[1])));
        Shape { crop: [a[0], a[1], z[0], z[1]], ..*self }
    }

    /// Does the whole crop lie within the photo?
    fn inside(&self, size: [f32; 2]) -> bool {
        let f = self.frame(size);
        [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].iter().all(|(p, q)| {
            (0..2).all(|i| {
                let n = (f.from[i] + p * f.w * f.x[i] + q * f.h * f.y[i]) / size[i];
                (-1e-4..=1.0001).contains(&n)
            })
        })
    }

    /// As far as the crop can move towards `to` without leaving the photo.
    pub fn towards(&self, to: Shape, size: [f32; 2]) -> Shape {
        if to.inside(size) {
            return to;
        }
        let mix = |k: f32| Shape {
            crop: std::array::from_fn(|i| self.crop[i] + (to.crop[i] - self.crop[i]) * k),
            ..to
        };
        let (mut a, mut b) = (0.0, 1.0);
        for _ in 0..18 {
            let m = (a + b) * 0.5;
            if mix(m).inside(size) { a = m } else { b = m }
        }
        mix(a)
    }

    /// Straightens the horizon: the crop stays in place with the same aspect ratio and shrinks only as much
    /// as needed to have no empty corners. `wish` is the crop as it was before rotating.
    pub fn straighten(&self, angle: f32, wish: &Shape, size: [f32; 2]) -> Shape {
        let f = wish.frame(size);
        let [l, t, r, b] = wish.crop;
        let mid = [(l + r) * 0.5, (t + b) * 0.5];
        let (s, c) = angle.to_radians().sin_cos();
        let d = [f.w * c - f.h * s, f.w * s + f.h * c];
        let at = |k: f32| {
            let h = [d[0] * k * 0.5 / size[0], d[1] * k * 0.5 / size[1]];
            Shape { crop: [mid[0] - h[0], mid[1] - h[1], mid[0] + h[0], mid[1] + h[1]], angle, ..*self }
        };
        at(0.02).towards(at(1.0), size)
    }

    /// The opposite of `warp`: where a place of the original (0 to 1) ends up in the corrected photo.
    pub fn unwarp(&self, [u, v]: [f32; 2], size: [f32; 2]) -> [f32; 2] {
        let long = size[0].max(size[1]);
        let k = [size[0] / long, size[1] / long];
        let to = [(u - 0.5) * 2.0 * k[0], (v - 0.5) * 2.0 * k[1]];
        let (mut x, mut y) = (to[0], to[1]);
        for _ in 0..if self.distortion == 0.0 { 0 } else { 6 } {
            let m = 1.0 - self.distortion * 0.18 * (x * x + y * y);
            (x, y) = (to[0] / m, to[1] / m);
        }
        let m = 1.0 / (1.0 - self.persp_h * 0.3 * x - self.persp_v * 0.3 * y).max(0.05);
        (x, y) = (x * m, y * m);
        let (s, c) = self.rotate.to_radians().sin_cos();
        (x, y) = (x * c - y * s, y * c + x * s);
        x = x * self.scale + self.shift[0] * 0.02;
        y = y * self.scale - self.shift[1] * 0.02;
        [x / k[0] * 0.5 + 0.5, y / k[1] * 0.5 + 0.5]
    }

    /// Is there a piece of the photo everywhere, with no empty corners after the perspective?
    pub fn covers(&self, size: [f32; 2]) -> bool {
        let turn = self.rotate.to_radians().sin_cos();
        (0..=16).map(|i| i as f32 / 16.0).all(|t| {
            [[t, 0.0], [t, 1.0], [0.0, t], [1.0, t]].into_iter().all(|p| self.warp(p, size, turn).iter().all(|v| (0.0..=1.0).contains(v)))
        })
    }

    /// Perspective: from a place in the corrected photo (0 to 1) to a place in the original.
    fn warp(&self, [u, v]: [f32; 2], size: [f32; 2], turn: (f32, f32)) -> [f32; 2] {
        let long = size[0].max(size[1]);
        let k = [size[0] / long, size[1] / long];
        let mut x = ((u - 0.5) * 2.0 * k[0] - self.shift[0] * 0.02) / self.scale;
        let mut y = ((v - 0.5) * 2.0 * k[1] + self.shift[1] * 0.02) / self.scale;
        if turn.0 != 0.0 {
            (x, y) = (x * turn.1 + y * turn.0, y * turn.1 - x * turn.0);
        }
        let m = 1.0 / (1.0 + self.persp_h * 0.3 * x + self.persp_v * 0.3 * y).max(0.05);
        (x, y) = (x * m, y * m);
        let m = 1.0 - self.distortion * 0.18 * (x * x + y * y);
        [x * m / k[0] * 0.5 + 0.5, y * m / k[1] * 0.5 + 0.5]
    }
}

pub fn plain_size([w, h]: [usize; 2], orientation: u16) -> [usize; 2] {
    if orientation >= 5 { [h, w] } else { [w, h] }
}

// ---------------------------------------------------------------- colors

fn to_linear(e: f32) -> f32 {
    if e <= 0.04045 { e / 12.92 } else { ((e + 0.055) / 1.055).powf(2.4) }
}

fn to_encoded(l: f32) -> f32 {
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn luma(c: [f32; 3]) -> f32 {
    c[0] * 0.2627 + c[1] * 0.678 + c[2] * 0.0593
}

/// Color of light with the given temperature and tint, as XYZ with luminance 1.
fn light([kelvin, tint]: [f32; 2]) -> [f32; 3] {
    // Black body curve in the uv plane (Krystek's approximation).
    let uv = |t: f32| {
        let u = (0.860_117_76 + 1.541_182_5e-4 * t + 1.286_412_1e-7 * t * t)
            / (1.0 + 8.424_202e-4 * t + 7.081_451_6e-7 * t * t);
        let v = (0.317_398_73 + 4.228_062_5e-5 * t + 4.204_816_9e-8 * t * t)
            / (1.0 - 2.897_418_2e-5 * t + 1.614_560_5e-7 * t * t);
        [u, v]
    };
    let t = kelvin.clamp(1500.0, 50_000.0);
    let (a, b) = (uv(t * 0.99), uv(t * 1.01));
    let d = [b[0] - a[0], b[1] - a[1]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt().max(1e-9);
    // Perpendicular to the curve; positive tint means greener light, so a more magenta photo.
    let o = tint / 3000.0 / len;
    let p = uv(t);
    let (u, v) = (p[0] + d[1] * o, p[1] - d[0] * o);
    let k = 2.0 * u - 8.0 * v + 4.0;
    let (x, y) = (3.0 * u / k, 2.0 * v / k);
    [x / y, 1.0, (1.0 - x - y) / y]
}

fn times(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Red, green and blue multipliers for a white balance change.
fn white_gain(from: [f32; 2], to: [f32; 2]) -> [f32; 3] {
    const CONE: [[f32; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    const BACK: [[f32; 3]; 3] =
        [[0.986_993, -0.147_054, 0.159_963], [0.432_305, 0.518_36, 0.049_291], [-0.008_529, 0.040_043, 0.968_487]];
    const RGB: [[f32; 3]; 3] =
        [[2.493_497, -0.931_384, -0.402_711], [-0.829_489, 1.762_664, 0.023_625], [0.035_846, -0.076_172, 0.956_885]];
    const DAY: [f32; 3] = [0.950_47, 1.0, 1.088_83];
    // Light `to` as it looks in a photo balanced for `from`; that is what should become white.
    let (a, d) = (times(&CONE, light(from)), times(&CONE, DAY));
    let c = times(&CONE, light(to));
    let seen = times(&RGB, times(&BACK, std::array::from_fn(|i| c[i] / a[i] * d[i])));
    let g = seen.map(|x| 1.0 / x.clamp(0.15, 6.0));
    let k = 1.0 / luma(g);
    g.map(|x| x * k)
}

/// Lookup table with interpolation for input 0 to 1; powers would take too long on every pixel.
struct Table(Vec<f32>);

impl Table {
    fn new(n: usize, f: impl Fn(f32) -> f32) -> Self {
        Self((0..=n + 1).map(|i| f((i as f32 / n as f32).min(1.0))).collect())
    }
    #[inline]
    fn at(&self, x: f32) -> f32 {
        let p = x.clamp(0.0, 1.0) * (self.0.len() - 2) as f32;
        let i = p as usize;
        self.0[i] + (self.0[i + 1] - self.0[i]) * (p - i as f32)
    }
}

/// Small blurred luminance map: the surroundings decide what is shadow and what is highlight.
struct Around {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Around {
    /// `n` is the longer side of the map, `r` the blur radius.
    fn new(src: &Pixels, n: usize, r: usize) -> Self {
        let [sw, sh] = src.size;
        let k = (n as f32 / sw.max(sh) as f32).min(1.0);
        let (w, h) = (((sw as f32 * k) as usize).clamp(1, sw), ((sh as f32 * k) as usize).clamp(1, sh));
        let mut v = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                // Averaging 4 × 4 samples of each cell suppresses noise.
                let mut sum = 0.0;
                for j in 0..4 {
                    for i in 0..4 {
                        let sx = (x * 4 + i) * sw / (w * 4);
                        let sy = (y * 4 + j) * sh / (h * 4);
                        let c = src.px[sy * sw + sx];
                        sum += luma([c.r(), c.g(), c.b()].map(|b| b as f32 / 255.0));
                    }
                }
                v.push(sum / 16.0);
            }
        }
        let mut a = Self { w, h, v };
        for _ in 0..3 {
            a.blur(r);
        }
        a
    }

    fn blur(&mut self, r: usize) {
        let (w, h) = (self.w, self.h);
        let pass = |v: &[f32], n: usize, lines: usize, at: &dyn Fn(usize, usize) -> usize| {
            let mut out = vec![0.0; v.len()];
            for l in 0..lines {
                // Sliding sum: the blur takes equally long at any radius.
                let mut sum: f32 = (0..r.min(n)).map(|k| v[at(k, l)]).sum();
                for i in 0..n {
                    if i + r < n {
                        sum += v[at(i + r, l)];
                    }
                    if i > r {
                        sum -= v[at(i - r - 1, l)];
                    }
                    out[at(i, l)] = sum / ((i + r).min(n - 1) - i.saturating_sub(r) + 1) as f32;
                }
            }
            out
        };
        self.v = pass(&self.v, w, h, &|x, y| y * w + x);
        self.v = pass(&self.v, h, w, &|y, x| y * w + x);
    }

    fn row(&self) -> Row<'_> {
        Row { map: self, cell: usize::MAX, c: [0.0; 4] }
    }
}

/// Neighboring pixels fall into the same map cell, so its corners need not be read again.
struct Row<'a> {
    map: &'a Around,
    cell: usize,
    c: [f32; 4],
}

impl Row<'_> {
    #[inline]
    fn at(&mut self, u: f32, v: f32) -> f32 {
        let m = self.map;
        let x = (u * m.w as f32 - 0.5).clamp(0.0, (m.w - 1) as f32);
        let y = (v * m.h as f32 - 0.5).clamp(0.0, (m.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let cell = y0 * m.w + x0;
        if cell != self.cell {
            self.cell = cell;
            let (right, down) = (usize::from(x0 + 1 < m.w), if y0 + 1 < m.h { m.w } else { 0 });
            self.c = [m.v[cell], m.v[cell + right], m.v[cell + down], m.v[cell + down + right]];
        }
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let [a, b, c, d] = self.c;
        let (top, low) = (a + (b - a) * fx, c + (d - c) * fx);
        top + (low - top) * fy
    }
}

/// A point between four neighboring pixels.
fn sample(src: &Pixels, u: f32, v: f32) -> [f32; 3] {
    let [w, h] = src.size;
    let x = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let g = |x: usize, y: usize| {
        let c = src.px[y * w + x];
        [c.r() as f32, c.g() as f32, c.b() as f32]
    };
    let (a, b, c, d) = (g(x0, y0), g(x1, y0), g(x0, y1), g(x1, y1));
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let low = c[i] + (d[i] - c[i]) * fx;
        (top + (low - top) * fy) / 255.0
    })
}

/// A photo prepared for repeated adjustments.
pub struct Base {
    px: Pixels,
    around: Around,
    /// A finer map for texture, built only when needed.
    fine: std::sync::OnceLock<Around>,
    pub facts: Facts,
}

/// White beyond the edge of a straightened photo. One step less alpha is invisible, but it is not blown.
pub const EMPTY: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 254);

/// Lost detail at a pixel: 1 is a blown highlight (at least one channel maxed out), 0 pure black.
pub fn lost(c: Color32) -> Option<usize> {
    let b = [c.r(), c.g(), c.b()];
    if c == EMPTY {
        None
    } else if b.iter().any(|v| *v >= 254) {
        Some(1)
    } else {
        b.iter().all(|v| *v <= 1).then_some(0)
    }
}

/// Colors that mark pure black and blown highlights.
pub const LOST: [Color32; 2] = [Color32::from_rgb(50, 125, 255), Color32::from_rgb(255, 45, 45)];

/// Transparent image that marks only the places without detail. `None` if there are none.
pub fn warning(p: &Pixels, which: [bool; 2]) -> Option<Pixels> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let part = p.px.len().div_ceil(threads).max(1);
    let mut px = vec![Color32::TRANSPARENT; p.px.len()];
    let mut any = false;
    std::thread::scope(|scope| {
        let work = |(from, to): (&[Color32], &mut [Color32])| {
            let mut any = false;
            for (c, out) in from.iter().zip(to) {
                if let Some(i) = lost(*c).filter(|i| which[*i]) {
                    *out = LOST[i];
                    any = true;
                }
            }
            any
        };
        let all: Vec<_> = p.px.chunks(part).zip(px.chunks_mut(part)).map(|c| scope.spawn(move || work(c))).collect();
        any = all.into_iter().fold(false, |a, t| t.join().unwrap_or(false) || a);
    });
    any.then_some(Pixels { size: p.size, px })
}

impl Base {
    pub fn new(mut px: Pixels, facts: Facts) -> Self {
        // JPEG has no transparency; transparent places will be white, as on paper.
        for c in px.px.iter_mut().filter(|c| c.a() < 255) {
            let k = 255 - c.a();
            *c = Color32::from_rgb(
                c.r().saturating_add(k),
                c.g().saturating_add(k),
                c.b().saturating_add(k),
            );
        }
        let around = Around::new(&px, 256, 4);
        Self { px, around, fine: Default::default(), facts }
    }

    /// Size of the unrotated photo.
    pub fn size(&self) -> [f32; 2] {
        plain_size(self.px.size, self.facts.orientation).map(|n| n as f32)
    }

    /// A downscaled copy for smooth slider dragging.
    pub fn smaller(&self, max: usize) -> Option<Base> {
        let [w, h] = self.px.size;
        let k = max as f32 / w.max(h) as f32;
        if k >= 0.8 {
            return None;
        }
        let (nw, nh) = (((w as f32 * k) as usize).max(1), ((h as f32 * k) as usize).max(1));
        let mut px = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
            for x in 0..nw {
                let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
                let mut s = [0u32; 3];
                for row in y0..y1 {
                    for c in &self.px.px[row * w + x0..row * w + x1] {
                        s[0] += c.r() as u32;
                        s[1] += c.g() as u32;
                        s[2] += c.b() as u32;
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u32;
                px.push(Color32::from_rgb((s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8));
            }
        }
        Some(Base::new(Pixels { size: [nw, nh], px }, self.facts))
    }

    pub fn pixels(&self) -> &Pixels {
        &self.px
    }

    /// Colors as color selection sees them: after light and saturation, before color adjustments.
    fn plain_tone(&self, look: &Look) -> Tone {
        let l = Look { colors: Arc::default(), extra: None, vignette: 0.0, film: None, ..look.clone() };
        Tone::new(&l, &self.facts, &TUNE)
    }

    /// Color at a place (0 to 1) of the unrotated photo, averaged over a small neighborhood.
    pub fn pick(&self, look: &Look, p: [f32; 2]) -> [f32; 3] {
        let tone = self.plain_tone(look);
        let [w, h] = self.px.size.map(|n| n as f32);
        let [u, v] = turned(self.facts.orientation, p);
        let mut near = self.around.row();
        let mut sum = [0.0; 3];
        for i in 0..25 {
            let (u, v) = (u + (i % 5 - 2) as f32 / w, v + (i / 5 - 2) as f32 / h);
            let c = tone.apply(sample(&self.px, u, v), near.at(u, v), None, 0.0);
            sum = std::array::from_fn(|k| sum[k] + c[k] / 25.0);
        }
        sum
    }

    /// Mask of everything similar to the selected color; drawn for the unrotated photo.
    pub fn color_mask(&self, look: &Look, s: &Swatch) -> Option<crate::mask::Stroke> {
        let tone = self.plain_tone(look);
        let size = self.size();
        let k = 420.0 / size[0].max(size[1]);
        let [w, h] = size.map(|n| ((n * k) as usize).max(2));
        let mut map = Vec::with_capacity(w * h);
        for y in 0..h {
            let mut near = self.around.row();
            for x in 0..w {
                let [u, v] = turned(self.facts.orientation, [(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32]);
                let c = tone.apply(sample(&self.px, u, v), near.at(u, v), None, 0.0);
                map.push(s.weight(color::hsv(c)));
            }
        }
        color::painted(&map, w, h)
    }

    pub fn render(&self, look: &Look) -> Pixels {
        self.render_with(look, None)
    }

    pub fn render_with(&self, look: &Look, show: Option<&Show>) -> Pixels {
        self.render_part(look, show, WHOLE).0
    }

    /// Only the part of the result given in fractions; when zoomed in, the whole photo need not be computed.
    /// Also returns which area the part really covers after rounding to whole pixels.
    pub fn render_part(&self, look: &Look, show: Option<&Show>, part: [f32; 4]) -> (Pixels, [f32; 4]) {
        let s = &look.shape;
        let file = self.facts.orientation.max(1);
        let [w, h] = s.size(self.px.size, file);
        let cut = |k: f32, n: usize| k.clamp(0.0, 1.0) * n as f32;
        let from = [(cut(part[0], w) as usize).min(w - 1), (cut(part[1], h) as usize).min(h - 1)];
        let to = [(cut(part[2], w).ceil() as usize).clamp(from[0] + 1, w), (cut(part[3], h).ceil() as usize).clamp(from[1] + 1, h)];
        let size = [to[0] - from[0], to[1] - from[1]];
        let mut px = vec![Color32::BLACK; size[0] * size[1]];
        let tone = Tone::new(look, &self.facts, &TUNE);
        let o = s.shown(file);
        let warped = s.warped();
        let plain = self.size();
        let mut f = s.frame(plain);
        if s.angle == 0.0 {
            // Whole crop pixels, so that the image is not blurred when there is no rotation.
            f.from = f.from.map(f32::round);
            (f.w, f.h) = (f.w.round().max(1.0), f.h.round().max(1.0));
        }
        let locals: Vec<(Weight, Tone)> = look
            .locals
            .iter()
            .filter(|l| l.acts())
            .map(|l| (Weight::new(l, plain), Tone::new(&l.over(look), &self.facts, &TUNE)))
            .collect();
        let only = match show {
            Some(Show::Color(s)) => Some((*s, self.plain_tone(look))),
            _ => None,
        };
        let show = match show {
            Some(Show::Mask(l)) => Some(Weight::new(l, plain)),
            _ => None,
        };
        let texture = look.texture != 0.0 || locals.iter().any(|l| l.1.texture != 0.0);
        let fine = texture.then(|| self.fine.get_or_init(|| Around::new(&self.px, 1200, 1)));
        let turn = s.rotate.to_radians().sin_cos();
        // Position in pixels, stored as we have them, for a point of the result; it changes linearly.
        let place = |x: f32, y: f32| {
            let [p, q] = unturned(o, [x / w as f32, y / h as f32]);
            let (p, q) = (p * f.w, q * f.h);
            [(f.from[0] + p * f.x[0] + q * f.y[0]) / plain[0], (f.from[1] + p * f.x[1] + q * f.y[1]) / plain[1]]
        };
        let step = {
            let a = place(0.5, 0.5);
            let b = place(1.5, 0.5);
            [b[0] - a[0], b[1] - a[1]]
        };
        let grain = Grain::new(&look.fine, plain.map(|n| n as usize), step);
        let simple = grain.is_none() && tone.none && locals.is_empty() && show.is_none() && only.is_none();
        let [sw, sh] = self.px.size;
        let straight = !warped && s.angle == 0.0 && o == file;
        let corner = turned(file, place(0.0, 0.0));
        let off = [(corner[0] * sw as f32).round() as usize, (corner[1] * sh as f32).round() as usize];
        let straight = straight && off[0] + w <= sw && off[1] + h <= sh;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let part = size[1].div_ceil(threads * 4).max(1);
        let rows = std::sync::Mutex::new(px.chunks_mut(part * size[0]).enumerate());
        let line = |y: usize, out: &mut [Color32]| {
            let first = from[0] as f32 + 0.5;
            let (a, b) = (turned(file, place(first, y as f32 + 0.5)), turned(file, place(first + 1.0, y as f32 + 0.5)));
            let step = [b[0] - a[0], b[1] - a[1]];
            let edge = (y as f32 + 0.5) / h as f32 * 2.0 - 1.0;
            let mut near = self.around.row();
            let mut near_fine = fine.map(Around::row);
            for (i, out) in out.iter_mut().enumerate() {
                let (u, v, c) = if straight {
                    let i = i + from[0];
                    let c = self.px.px[(y + off[1]) * sw + i + off[0]];
                    if simple {
                        *out = c;
                        continue;
                    }
                    let u = (i + off[0]) as f32 + 0.5;
                    let v = (y + off[1]) as f32 + 0.5;
                    (u / sw as f32, v / sh as f32, [c.r(), c.g(), c.b()].map(|b| b as f32 / 255.0))
                } else {
                    let mut at = [a[0] + step[0] * i as f32, a[1] + step[1] * i as f32];
                    if warped {
                        at = turned(file, s.warp(unturned(file, at), plain, turn));
                    }
                    if !(-0.002..=1.002).contains(&at[0]) || !(-0.002..=1.002).contains(&at[1]) {
                        *out = if warped { EMPTY } else { Color32::from_gray(24) };
                        continue;
                    }
                    (at[0], at[1], sample(&self.px, at[0], at[1]))
                };
                let c = if simple {
                    c
                } else {
                    let r2 = if look.vignette == 0.0 {
                        0.0
                    } else {
                        let x = (i as f32 + first) / w as f32 * 2.0 - 1.0;
                        (x * x + edge * edge) * 0.5
                    };
                    let detail = near_fine.as_mut().map(|f| f.at(u, v));
                    let around = near.at(u, v);
                    let all = if tone.none { c } else { tone.apply(c, around, detail, r2) };
                    let mut mixed = all;
                    if !locals.is_empty() || show.is_some() {
                        let [x, y] = unturned(file, [u, v]);
                        let light = luma(c);
                        for (weight, tone) in &locals {
                            let k = weight.at(x, y, light);
                            if k > 0.002 {
                                let one = tone.apply(c, around, detail, r2);
                                mixed = std::array::from_fn(|i| mixed[i] + (one[i] - all[i]) * k);
                            }
                        }
                        if let Some(s) = &show {
                            let k = s.at(x, y, light) * 0.55;
                            mixed = [mixed[0] + (0.95 - mixed[0]) * k, mixed[1] * (1.0 - k), mixed[2] * (1.0 - k)];
                        }
                    }
                    if let Some((s, tone)) = &only {
                        let k = s.weight(color::hsv(tone.apply(c, around, detail, 0.0)));
                        let y = luma(mixed) * 0.8 + 0.06;
                        mixed = mixed.map(|v| y + (v - y) * k);
                    }
                    if let Some(g) = &grain {
                        let [x, y] = unturned(file, [u, v]);
                        mixed = g.apply(mixed, x, y);
                    }
                    mixed
                };
                let b = c.map(|f| (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                *out = Color32::from_rgb(b[0], b[1], b[2]);
            }
        };
        std::thread::scope(|scope| {
            let work = || {
                loop {
                    let Some((n, chunk)) = rows.lock().ok().and_then(|mut r| r.next()) else { return };
                    chunk.chunks_mut(size[0]).enumerate().for_each(|(k, out)| line(from[1] + n * part + k, out));
                }
            };
            // Small thumbnails already run on several threads elsewhere, more would only slow them down.
            let more = if size[0] * size[1] > 400_000 { threads - 1 } else { 0 };
            for _ in 0..more {
                scope.spawn(work);
            }
            work();
        });
        let real = [from[0] as f32 / w as f32, from[1] as f32 / h as f32, to[0] as f32 / w as f32, to[1] as f32 / h as f32];
        (Pixels { size, px }, real)
    }

    /// Settings of light and vibrance that suit the photo; the other colors, crop and the rest stay as they are.
    pub fn auto(&self, look: &Look) -> Look {
        let small = self.smaller(360);
        let base = small.as_ref().unwrap_or(self);
        let start = Look {
            exposure: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, whites: 0.0, blacks: 0.0, vignette: 0.0,
            fine: Fine::default(), locals: Arc::default(), spots: Arc::default(), ..look.clone()
        };
        // Brightness below which the given shares of the photo lie.
        let shares = |l: &Look| {
            let mut n = [0usize; 256];
            let p = base.render(l);
            let mut all = 0;
            for c in p.px.iter().filter(|c| **c != EMPTY) {
                n[(luma([c.r(), c.g(), c.b()].map(|b| b as f32)) + 0.5) as usize & 255] += 1;
                all += 1;
            }
            move |share: f32| {
                let mut left = (all as f32 * share) as usize;
                n.iter().position(|c| { let is = *c > left; left = left.saturating_sub(*c); is }).unwrap_or(255) as f32 / 255.0
            }
        };
        // Finds the position of a slider that brings the measured value to the goal.
        let find = |from: f32, to: f32, goal: f32, value: &dyn Fn(f32) -> f32| {
            let (mut a, mut b) = (from, to);
            for _ in 0..8 {
                let m = (a + b) * 0.5;
                if value(m) < goal { a = m } else { b = m }
            }
            (a + b) * 0.5
        };
        let mut l = start.clone();
        let two = |v: f32| (v * 100.0).round() / 100.0;
        let part = |v: f32, max: f32| two(v.clamp(0.0, 1.0) * max);
        let first = shares(&start);
        // Only bright places that still have some drawing are worth toning down, a blown sky would turn gray.
        let blown = [0.99, 0.97, 0.94, 0.9, 0.85, 0.8].iter().take_while(|q| first(**q) > 0.975).count() as f32 / 6.0;
        let middle = |s: &dyn Fn(f32) -> f32| (s(0.25) + s(0.5) * 2.0 + s(0.75)) / 4.0;
        let wish = find(-1.5, 2.5, 0.41, &|v| middle(&shares(&Look { exposure: v, ..start.clone() })));
        l.exposure = if wish > 0.0 {
            // Bright places tell a dark scene (a night, a hall with spotlights) from an underexposed photo:
            // when they are already bright, the dark belongs to the photo.
            let room = |share: f32, goal: f32| find(0.0, 2.0, goal, &|v| shares(&Look { exposure: v, ..start.clone() })(share));
            (wish * 0.6).min(room(0.96, 0.86) * 0.3 + room(0.99, 0.93) * 0.7).min(1.2)
        } else {
            // Snow or white walls should stay white.
            (wish * 0.3).max(-0.4) * (1.0 - blown)
        };
        l.exposure = (l.exposure * 20.0).round() / 20.0;
        let s = shares(&l);
        // Shadows open where something is hidden in them; a place that is really black would only show noise.
        let hidden = (s(0.35) / 0.12).clamp(0.0, 1.0);
        l.shadows = part((0.3 - s(0.25)) / 0.25 * (0.4 + 0.6 * hidden), 0.3);
        l.highlights = -part((s(0.93) - 0.8) / 0.18 * (1.0 - blown), 0.35);
        l.contrast = part((0.75 - (first(0.9) - first(0.1))) / 0.4, 0.12);
        // What was white stays white, only brightening may need a little taken back.
        let low = if l.exposure > 0.0 { -0.1 } else { 0.0 };
        l.whites = two(find(low, 0.35, 0.975, &|v| shares(&Look { whites: v, ..l.clone() })(0.995)));
        // Black stays black, only a gray veil goes away.
        l.blacks = two(find(-0.35, 0.0, 0.015, &|v| shares(&Look { blacks: v, ..l.clone() })(0.005)));
        // Paler photos get a little more color; what the user has already set stays.
        let gray = look.extra.as_ref().is_some_and(|x| x.gray);
        if look.vibrance == 0.0 && look.saturation == 0.0 && !gray {
            let p = base.render(&l);
            let (sum, n) = p.px.iter().filter(|c| **c != EMPTY).fold((0.0, 0), |(s, n), c| {
                let (max, min) = (c.r().max(c.g()).max(c.b()), c.r().min(c.g()).min(c.b()));
                (s + (max - min) as f32 / max.max(24) as f32, n + 1)
            });
            let vivid = sum / n.max(1) as f32;
            // Fog and photos without colors should stay as they are.
            l.vibrance = part(smooth(vivid / 0.12) * (0.55 - vivid) / 0.35, 0.2);
        }
        Look {
            exposure: l.exposure, contrast: l.contrast, highlights: l.highlights, shadows: l.shadows, whites: l.whites, blacks: l.blacks, vibrance: l.vibrance,
            ..look.clone()
        }
    }

    /// White balance that makes the place (0 to 1 in the unrotated photo) gray. For RAW these are kelvins
    /// and tint, otherwise the shifts of both sliders. `None` if the place is blown or black.
    pub fn neutral(&self, p: [f32; 2], raw: bool) -> Option<[f32; 2]> {
        let [w, h] = self.px.size.map(|n| n as f32);
        let [u, v] = turned(self.facts.orientation, p);
        let mut c = [0.0; 3];
        for i in 0..49 {
            let s = sample(&self.px, u + (i % 7 - 3) as f32 / w, v + (i / 7 - 3) as f32 / h);
            if s.iter().any(|x| *x > 0.99) {
                return None;
            }
            c = std::array::from_fn(|k| c[k] + to_linear(s[k]) / 49.0);
        }
        if luma(c) < 0.003 {
            return None;
        }
        self.balance(c, raw)
    }

    /// White balance estimated from the whole photo. It goes only part of the way, so that the mood of
    /// the light stays, and a strong color like a sunset is not taken for a mistake as a whole.
    pub fn auto_white(&self, raw: bool) -> Option<[f32; 2]> {
        let small = self.smaller(360);
        let c = cast(&small.as_ref().unwrap_or(self).px)?;
        let far = (c[0] / c[1]).ln().hypot((c[2] / c[1]).ln());
        let part = 0.55 * (0.4 / far.max(0.4));
        self.balance(c.map(|x| x.powf(part)), raw)
    }

    /// Sliders that turn the given linear color gray.
    fn balance(&self, c: [f32; 3], raw: bool) -> Option<[f32; 2]> {
        let from = self.facts.white.filter(|_| raw);
        // The temperature is searched on a scale where every step looks equally large to the eye.
        let value = |a: f32, b: f32| match from {
            Some(_) => [1e6 / (260.0 - a * 230.0), b * 150.0],
            None => [a, b],
        };
        let color = |v: [f32; 2]| {
            let g = match from {
                Some(f) => white_gain(f, v),
                None => white_gain([5500.0, 0.0], [1e6 / (1e6 / 5500.0 - v[0] * 70.0), v[1] * 70.0]),
            };
            let c: [f32; 3] = std::array::from_fn(|i| c[i] * g[i]);
            (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])) / luma(c).max(1e-4)
        };
        let (mut best, mut mid, mut reach) = (f32::MAX, [0.0f32; 2], 1.0);
        for _ in 0..5 {
            let around = mid;
            for i in 0..=400 {
                let at = |k: i32, m: f32| (m + (k - 10) as f32 / 10.0 * reach).clamp(-1.0, 1.0);
                let q = [at(i % 21, around[0]), at(i / 21, around[1])];
                let bad = color(value(q[0], q[1]));
                if bad < best {
                    (best, mid) = (bad, q);
                }
            }
            reach *= 0.2;
        }
        let v = value(mid[0], mid[1]);
        Some(if from.is_some() { [(v[0] / 50.0).round() * 50.0, v[1].round()] } else { v.map(|x| (x * 100.0).round() / 100.0) })
    }
}

/// The color of light in the photo, linear. Two guesses are averaged: from the brighter places and from
/// sharp edges, where a large blue sky or a lawn does not count much. `None` when nearly everything is blown or black.
fn cast(p: &Pixels) -> Option<[f32; 3]> {
    let [w, h] = p.size;
    let table: Vec<f32> = (0..256).map(|v| to_linear(v as f32 / 255.0)).collect();
    let good = |c: &Color32| *c != EMPTY && c.r().max(c.g()).max(c.b()) < 247 && c.r().min(c.g()).min(c.b()) > 5;
    let linear = |c: &Color32| [c.r(), c.g(), c.b()].map(|v| table[v as usize]);
    let (mut light, mut edge, mut n) = ([0.0f64; 3], [0.0f64; 3], 0);
    for y in 0..h {
        for x in 0..w {
            let at = &p.px[y * w + x];
            if !good(at) {
                continue;
            }
            let c = linear(at);
            n += 1;
            for i in 0..3 {
                light[i] += (c[i] as f64).powi(5);
            }
            if x + 2 >= w || y + 2 >= h {
                continue;
            }
            let (a, b) = (&p.px[y * w + x + 2], &p.px[(y + 2) * w + x]);
            if good(a) && good(b) {
                let (a, b) = (linear(a), linear(b));
                for i in 0..3 {
                    edge[i] += (((c[i] - a[i]).powi(2) + (c[i] - b[i]).powi(2)) as f64).powf(2.5);
                }
            }
        }
    }
    if n * 20 < w * h || n == 0 {
        return None;
    }
    let ratio = |s: [f64; 3]| [0, 2].map(|i| ((s[i].max(1e-20) / s[1].max(1e-20)).ln() / 5.0) as f32);
    let l = ratio(light);
    // A smooth area has no edges to judge by.
    let e = if edge.iter().all(|v| *v > 1e-12) { ratio(edge) } else { l };
    let c = [((l[0] + e[0]) * 0.5).exp(), 1.0, ((l[1] + e[1]) * 0.5).exp()];
    let y = luma(c);
    Some(c.map(|x| x / y))
}

/// Strengths of the individual sliders, tuned against photos developed in Lightroom.
#[derive(Clone, Copy, Debug)]
struct Tune {
    /// How softly brightening approaches white.
    shoulder: f32,
    /// The photo already carries the contrast of development, so the same impression needs more light.
    exposure: f32,
    shadows: [f32; 2],
    highlights: [f32; 2],
    whites: [f32; 2],
    blacks: [f32; 2],
    contrast: f32,
    vibrance: f32,
}

const TUNE: Tune = Tune {
    shoulder: 1.25,
    exposure: 1.37,
    shadows: [1.4, 4.0],
    highlights: [0.2, 0.55],
    whites: [0.28, 1.7],
    blacks: [0.15, 2.0],
    contrast: 0.6,
    vibrance: 0.3,
};

struct Tone {
    none: bool,
    clarity: f32,
    texture: f32,
    vignette: f32,
    saturation: f32,
    vibrance: f32,
    /// White balance and exposure for each color in one step.
    gain: [Table; 3],
    /// Brightening by the luminance of the surroundings, and that luminance after exposure.
    lift: Table,
    near: Table,
    /// Contrast, whites, blacks and curves in one step.
    curve: [Table; 3],
    extra: Option<Arc<Extra>>,
    colors: Option<Arc<Cube>>,
    hue: Option<f32>,
    toning: [f32; 2],
    film: Option<(Arc<Cube>, f32)>,
}

impl Tone {
    fn new(l: &Look, facts: &Facts, k: &Tune) -> Self {
        let mut white = match (l.white, facts.white) {
            (Some(to), Some(from)) => white_gain(from, to),
            _ => [1.0; 3],
        };
        if l.temperature != 0.0 || l.tint != 0.0 {
            // For an already developed photo, shift by the same amount on a perceptually uniform scale.
            let to = 1e6 / (1e6 / 5500.0 - l.temperature * 70.0);
            let more = white_gain([5500.0, 0.0], [to, l.tint * 70.0]);
            white = std::array::from_fn(|i| white[i] * more[i]);
        }
        let e = 2f32.powf(l.exposure * k.exposure);
        let (p, haze) = (k.shoulder, l.dehaze);
        let light_up = move |x: f32, g: f32| {
            let x = to_linear(x);
            // Brightening approaches white gradually, otherwise the bright places would merge.
            let y = if g > 1.0 { g * x / (1.0 + (g - 1.0) * x.powf(p)) } else { g * x };
            let y = to_encoded(y.clamp(0.0, 1.0));
            if haze == 0.0 { y } else { ((y - haze * 0.12) / (1.0 - haze * 0.12)).max(0.0) }
        };
        let (sh, hi) = (l.shadows, l.highlights);
        let k = *k;
        let near = move |t: f32| light_up(t, e);
        let lift = move |t: f32| {
            let t = near(t);
            let dark = (1.0 - t).powf(k.shadows[1]) * smooth(t * 12.0 + 0.35);
            let light = smooth((t - k.highlights[1]) / (1.0 - k.highlights[1]));
            (1.0 + sh * k.shadows[0] * dark) * (1.0 + hi * k.highlights[0] * light)
        };
        let extra = l.extra.clone();
        let zones = extra.as_deref().map(|x| (x.zones, x.splits)).filter(|z| z.0 != [0.0; 4]);
        let splines: Vec<Option<Spline>> = (0..4)
            .map(|i| extra.as_deref().and_then(|x| Spline::new(&x.curves[i])))
            .collect();
        let look = [l.contrast, l.whites, l.blacks];
        let curve = |channel: usize, x: f32| {
            let [c, w, b] = look;
            let mut x = x;
            x += w * k.whites[0] * x.powf(k.whites[1]) * x;
            x += b * k.blacks[0] * (1.0 - x.min(1.0)).powf(k.blacks[1]) * smooth(x * 8.0 + 0.2);
            let x = x.clamp(0.0, 1.0);
            let mut x = if c >= 0.0 { x + (smooth(x) - x) * c * k.contrast } else { 0.5 + (x - 0.5) * (1.0 + c * k.contrast) };
            if let Some((z, at)) = &zones {
                x = zone_curve(x, z, at);
            }
            for s in [&splines[0], &splines[channel + 1]].into_iter().flatten() {
                x = s.at(x);
            }
            x
        };
        // Dehazing also livens up the colors a little.
        let saturation = (1.0 + l.saturation) * (1.0 + haze * 0.25) - 1.0;
        let extra = extra.filter(|x| {
            x.gray || x.bands != [[0.0; 8]; 3] || x.grade.iter().any(|g| g[1] != 0.0 || g[2] != 0.0)
        });
        let plain = Look {
            shape: Shape::default(),
            extra: None,
            white: None,
            locals: Arc::default(),
            colors: Arc::default(),
            spots: Arc::default(),
            fine: Fine::default(),
            camera: None,
            ..l.clone()
        };
        // A black and white photo has no colors, Lightroom skips them then too.
        let colors = if extra.as_deref().is_some_and(|x| x.gray) { None } else { Cube::of(&l.colors) };
        Self {
            none: plain == Look::default() && colors.is_none() && l.extra.as_deref().is_none_or(|x| *x == Extra::default()) && white == [1.0; 3],
            clarity: l.clarity + haze * 0.35,
            texture: l.texture,
            vignette: l.vignette,
            saturation,
            vibrance: l.vibrance * k.vibrance,
            gain: white.map(|g| Table::new(1020, |x| light_up(x, e * g))),
            lift: Table::new(1024, lift),
            near: Table::new(1024, near),
            curve: std::array::from_fn(|i| Table::new(1024, |x| curve(i, x))),
            extra,
            colors,
            hue: (l.hue != 0.0).then_some(l.hue),
            toning: l.toning,
            film: l.film.as_ref().filter(|f| f.strength > 0.0).and_then(|f| Some((film::table(&f.name).ok()?, f.strength))),
        }
    }

    #[inline]
    fn apply(&self, c: [f32; 3], around: f32, detail: Option<f32>, r2: f32) -> [f32; 3] {
        let mut c: [f32; 3] = std::array::from_fn(|i| self.gain[i].at(c[i]));
        let mut k = self.lift.at(around);
        if self.clarity != 0.0 || detail.is_some() {
            let y = luma(c);
            let middle = 1.0 - (2.0 * y - 1.0).powi(2);
            let mut add = (y - self.near.at(around)) * self.clarity * 0.7 * middle;
            if let Some(d) = detail {
                add += (y - self.near.at(d)) * self.texture * 0.9;
            }
            k *= ((y + add) / y.max(0.004)).clamp(0.3, 3.0);
        }
        // Brightening does not blow out the brightest channel, so the color does not change.
        let top = c[0].max(c[1]).max(c[2]);
        if k > 1.0 && top * k > 1.0 {
            k = (1.0 / top.max(0.004)).max(1.0);
        }
        c = std::array::from_fn(|i| self.curve[i].at(c[i] * k));
        if self.saturation != 0.0 || self.vibrance != 0.0 {
            let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            let vivid = (max - min) / max.max(0.004);
            let k = (1.0 + self.saturation) * (1.0 + self.vibrance * (1.0 - vivid));
            let y = luma(c);
            c = c.map(|x| y + (x - y) * k);
        }
        if let Some(x) = &self.colors {
            c = x.apply(c);
        }
        if let Some(x) = &self.extra {
            c = x.apply(c);
        }
        if let Some(turn) = self.hue {
            let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            if max - min > 0.001 {
                let y = luma(c);
                let n = from_hue((hue_of(c, max, max - min) + turn).rem_euclid(360.0), max, max - min);
                let k = y / luma(n).max(0.004);
                c = n.map(|x| x * k);
            }
        }
        if self.toning[1] != 0.0 {
            let (y, t) = (luma(c), from_hue(self.toning[0], 1.0, 1.0));
            let k = y / luma(t).max(0.05);
            c = std::array::from_fn(|i| c[i] + (t[i] * k - c[i]) * self.toning[1] * 0.5);
        }
        if let Some((x, k)) = &self.film {
            c = c.map(|v| v.clamp(0.0, 1.0));
            let n = x.apply(c);
            c = std::array::from_fn(|i| c[i] + (n[i] - c[i]) * k);
        }
        if r2 > 0.0 {
            let w = smooth((r2.sqrt() - 0.35) / 0.65);
            // A darker edge multiplies, a lighter one approaches white.
            c = if self.vignette < 0.0 {
                c.map(|x| x * (1.0 + self.vignette * w * 0.85))
            } else {
                c.map(|x| x + (1.0 - x) * self.vignette * w * 0.75)
            };
        }
        c
    }
}

/// Four parts of the curve; each raises or lowers its region and fades out at its edges.
fn zone_curve(x: f32, z: &[f32; 4], at: &[f32; 3]) -> f32 {
    let edges = [0.0, at[0], at[1], at[2], 1.0];
    let mut out = x;
    for i in 0..4usize {
        let (from, to) = (edges[i.saturating_sub(1)], edges[(i + 2).min(4)]);
        let k = (x - from) / (to - from).max(0.01);
        if z[i] != 0.0 && (0.0..=1.0).contains(&k) {
            out += z[i] * (k * std::f32::consts::PI).sin().powi(2) * (to - from) * 0.22;
        }
    }
    out.clamp(0.0, 1.0)
}

/// A smooth curve through the given points, it never overshoots between them.
pub struct Spline {
    p: Vec<[f32; 2]>,
    m: Vec<f32>,
}

impl Spline {
    pub fn new(p: &[[f32; 2]]) -> Option<Self> {
        if p.len() < 2 || p.windows(2).any(|w| w[1][0] <= w[0][0]) || p.iter().all(|q| q[0] == q[1]) {
            return None;
        }
        let d: Vec<f32> = p.windows(2).map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0])).collect();
        let m = (0..p.len())
            .map(|i| match (i.checked_sub(1).map(|j| d[j]), d.get(i)) {
                (Some(a), Some(b)) if a * b <= 0.0 => 0.0,
                (Some(a), Some(b)) => 2.0 * a * b / (a + b),
                (a, b) => a.or(b.copied()).unwrap_or(1.0),
            })
            .collect();
        Some(Self { p: p.to_vec(), m })
    }

    pub fn at(&self, x: f32) -> f32 {
        let n = self.p.len();
        if x <= self.p[0][0] {
            return self.p[0][1];
        }
        let Some(i) = (1..n).find(|i| x <= self.p[*i][0]) else { return self.p[n - 1][1] };
        let ([x0, y0], [x1, y1]) = (self.p[i - 1], self.p[i]);
        let h = x1 - x0;
        let t = (x - x0) / h;
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * y0
            + (t3 - 2.0 * t2 + t) * h * self.m[i - 1]
            + (3.0 * t2 - 2.0 * t3) * y1
            + (t3 - t2) * h * self.m[i]
    }
}

fn hue_of(c: [f32; 3], max: f32, d: f32) -> f32 {
    let h = if max == c[0] {
        (c[1] - c[2]) / d
    } else if max == c[1] {
        2.0 + (c[2] - c[0]) / d
    } else {
        4.0 + (c[0] - c[1]) / d
    };
    (h * 60.0).rem_euclid(360.0)
}

pub fn from_hue(h: f32, max: f32, d: f32) -> [f32; 3] {
    let k = |n: f32| {
        let t = (n + h / 60.0).rem_euclid(6.0);
        max - d * t.min(4.0 - t).clamp(0.0, 1.0)
    };
    [k(5.0), k(3.0), k(1.0)]
}

impl Extra {
    /// Share of the individual colors at a given hue: two neighbors and the weight of the second.
    fn band(h: f32) -> (usize, usize, f32) {
        const AT: [f32; 9] = [0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 275.0, 315.0, 360.0];
        let i = (1..8).find(|i| h < AT[*i]).unwrap_or(8) - 1;
        (i, (i + 1) % 8, (h - AT[i]) / (AT[i + 1] - AT[i]))
    }

    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let mut c = c.map(|x| x.clamp(0.0, 1.0));
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let d = max - min;
        if self.gray {
            let mut y = luma(c);
            if d > 0.001 {
                let (a, b, w) = Self::band(hue_of(c, max, d));
                let v = self.bands[2][a] * (1.0 - w) + self.bands[2][b] * w;
                y *= 1.0 + v * 0.9 * (d / max);
            }
            c = [y.clamp(0.0, 1.0); 3];
        } else if d > 0.001 && self.bands != [[0.0; 8]; 3] {
            let h = hue_of(c, max, d);
            let (a, b, w) = Self::band(h);
            let v = |i: usize| self.bands[i][a] * (1.0 - w) + self.bands[i][b] * w;
            let vivid = d / max;
            let y = luma(c);
            let mut n = from_hue((h + v(0) * 30.0).rem_euclid(360.0), max, d);
            // Changing hue or saturation must not change luminance; that has its own slider.
            let k = y / luma(n).max(0.004) * (1.0 + v(2) * 0.55 * vivid.sqrt());
            n = n.map(|x| x * k);
            let y = luma(n);
            let s = 1.0 + v(1);
            c = n.map(|x| y + (x - y) * s);
        }
        let y = luma(c).clamp(0.0, 1.0);
        let shift = self.balance * 0.25;
        let low = 1.0 - smooth((y + shift) / 0.6);
        let high = smooth((y + shift - 0.4) / 0.6);
        for (g, w) in self.grade.iter().zip([low, (1.0 - low - high).max(0.0), high, 1.0]) {
            if g[1] != 0.0 {
                let t = from_hue(g[0], 1.0, 1.0);
                let ty = luma(t);
                let k = g[1] * w * 0.35 * (4.0 * y * (1.0 - y)).max(0.15);
                c = std::array::from_fn(|i| c[i] + (t[i] - ty) * k);
            }
            c = c.map(|x| x * (1.0 + g[2] * w * 0.4));
        }
        c
    }
}

/// Dragging the crop. `grip` says which sides move; all `false` moves the whole crop.
/// `ratio` is the crop's aspect ratio in fractions of the photo (width / height).
pub fn drag_crop(c: [f32; 4], grip: [bool; 4], dx: f32, dy: f32, ratio: Option<f32>) -> [f32; 4] {
    const MIN: f32 = 0.05;
    let [mut l, mut t, mut r, mut b] = c;
    if grip == [false; 4] {
        let dx = dx.clamp(-l, 1.0 - r);
        let dy = dy.clamp(-t, 1.0 - b);
        return [l + dx, t + dy, r + dx, b + dy];
    }
    if grip[0] {
        l = (l + dx).clamp(0.0, r - MIN);
    }
    if grip[2] {
        r = (r + dx).clamp(l + MIN, 1.0);
    }
    if grip[1] {
        t = (t + dy).clamp(0.0, b - MIN);
    }
    if grip[3] {
        b = (b + dy).clamp(t + MIN, 1.0);
    }
    let Some(q) = ratio else { return [l, t, r, b] };
    // The opposite side stays in place, the other dimension is computed.
    let (mut w, mut h) = (r - l, b - t);
    if grip[0] || grip[2] { h = w / q } else { w = h * q }
    let max_w = if grip[0] { r } else { 1.0 - l };
    let max_h = if grip[1] { b } else { 1.0 - t };
    let k = (max_w / w).min(max_h / h).min(1.0);
    (w, h) = (w * k, h * k);
    let (l, r) = if grip[0] { (r - w, r) } else { (l, l + w) };
    let (t, b) = if grip[1] { (b - h, b) } else { (t, t + h) };
    [l, t, r, b]
}

/// The largest crop with the given aspect ratio around the center of the current one.
pub fn fit_crop(c: [f32; 4], q: f32) -> [f32; 4] {
    let (w, h) = if q >= 1.0 { (1.0, 1.0 / q) } else { (q, 1.0) };
    let place = |a: f32, b: f32, n: f32| ((a + b - n) * 0.5).clamp(0.0, 1.0 - n);
    let (l, t) = (place(c[0], c[2], w), place(c[1], c[3], h));
    [l, t, l + w, t + h]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(w: usize, h: usize) -> Pixels {
        let px = (0..w * h)
            .map(|i| Color32::from_rgb((i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 90))
            .collect();
        Pixels { size: [w, h], px }
    }

    fn base(p: Pixels) -> Base {
        Base::new(p, Facts::default())
    }

    fn mean(p: &Pixels) -> [f32; 3] {
        let n = p.px.len() as f32;
        let sum = |f: fn(&Color32) -> u8| p.px.iter().map(|c| f(c) as f32).sum::<f32>() / n;
        [sum(|c| c.r()), sum(|c| c.g()), sum(|c| c.b())]
    }

    /// Measurement: `cargo test --release speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn speed() {
        use crate::mask::Area;
        let tone = Look { exposure: 0.5, contrast: 0.2, shadows: 0.4, highlights: -0.5, vibrance: 0.2, ..Look::default() };
        let mut one = Local::new("m".into(), Area::Light([0.4, 0.6, 1.0, 1.0]));
        one.look.exposure = -0.5;
        let detail = Look { clarity: 0.3, texture: 0.3, dehaze: 0.2, ..tone.clone() };
        let masked = Look { locals: Arc::new(vec![one]), ..tone.clone() };
        for (w, h) in [(480, 320), (3456, 2304), (6240, 4160)] {
            let p = photo(w, h);
            for (name, look) in [("light and color", &tone), ("with detail", &detail), ("with mask", &masked)] {
                let took = |p: Pixels| {
                    let t = std::time::Instant::now();
                    std::hint::black_box(base(p).render(look));
                    t.elapsed().as_secs_f32() * 1000.0
                };
                let mut all: Vec<f32> = (0..5).map(|_| took(p.clone())).collect();
                all.sort_by(f32::total_cmp);
                println!("{w}×{h} {name}: {:.1} ms", all[2]);
            }
            let t = std::time::Instant::now();
            std::hint::black_box(warning(&p, [true; 2]));
            println!("{w}×{h} blown highlights: {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
        }
    }

    #[test]
    fn nothing_changes_nothing() {
        let p = photo(60, 40);
        assert!(base(p.clone()).render(&Look::default()).px == p.px);
        // Even the full computation with a tiny change returns almost the same.
        let out = base(p.clone()).render(&Look { contrast: 1e-6, ..Look::default() });
        let far = |a: &Color32, b: &Color32| (0..3).any(|i| a[i].abs_diff(b[i]) > 1);
        assert!(!out.px.iter().zip(&p.px).any(|(a, b)| far(a, b)));
        let x = Extra { gray: false, curves: [vec![[0.0, 0.0], [1.0, 1.0]], vec![], vec![], vec![]], ..Extra::default() };
        let out = base(p.clone()).render(&Look { extra: Some(Arc::new(x)), ..Look::default() });
        assert!(!out.px.iter().zip(&p.px).any(|(a, b)| far(a, b)));
    }

    #[test]
    fn part_is_the_same_as_whole() {
        let look = Look { exposure: 0.4, vignette: -0.5, ..Look::default() };
        for shape in [
            Shape::default(),
            Shape { orientation: 6, ..Shape::default() },
            Shape { crop: [0.1, 0.2, 0.8, 0.9], angle: 7.0, ..Shape::default() },
        ] {
            let look = Look { shape, ..look.clone() };
            let b = base(photo(90, 60));
            let all = b.render(&look);
            let (cut, at) = b.render_part(&look, None, [0.3, 0.25, 0.7, 0.6]);
            let [w, h] = all.size;
            let from = [(at[0] * w as f32).round() as usize, (at[1] * h as f32).round() as usize];
            assert!(at[0] <= 0.3 && at[2] >= 0.7 && cut.size[0] < w);
            for (i, c) in cut.px.iter().enumerate() {
                let o = all.px[(from[1] + i / cut.size[0]) * w + from[0] + i % cut.size[0]];
                assert!((0..3).all(|k| c[k].abs_diff(o[k]) <= 1), "{c:?} {o:?}");
            }
        }
    }

    #[test]
    fn lost_detail_is_marked() {
        let c = Color32::from_rgb;
        let px = vec![c(255, 255, 255), c(255, 90, 10), c(253, 253, 253), c(0, 1, 0), c(0, 0, 20), EMPTY];
        let p = Pixels { size: [3, 2], px };
        let (n, no) = (Color32::TRANSPARENT, [false; 2]);
        assert_eq!(warning(&p, [true; 2]).unwrap().px, [LOST[1], LOST[1], n, LOST[0], n, n]);
        assert_eq!(warning(&p, [true, false]).unwrap().px, [n, n, n, LOST[0], n, n]);
        assert!(warning(&p, no).is_none());
        // Empty corners left by perspective correction do not count as blown highlights.
        let gray = Pixels { size: [60, 40], px: vec![c(120, 120, 120); 2400] };
        let mut look = Look::default();
        look.shape.persp_v = 1.0;
        let out = base(gray).render(&look);
        assert!(out.px.contains(&EMPTY) && warning(&out, [true; 2]).is_none());
    }

    /// On real photos: `PHOTOS=<folder> OUT=<folder> cargo test --release auto_of_real -- --ignored --nocapture`. Only reads.
    #[test]
    #[ignore]
    fn auto_of_real_photos() {
        let out = std::path::PathBuf::from(std::env::var_os("OUT").unwrap());
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("PHOTOS").unwrap())).unwrap();
        let all: Vec<_> = l.items.iter().filter(|i| i.kind != crate::decode::Kind::Video).cloned().collect();
        let some: Vec<_> = all.iter().step_by((all.len() / 24).max(1)).cloned().collect();
        let lines = crate::kit::spread(&some, |i| {
            let raw = i.kind == crate::decode::Kind::Raw;
            let d = crate::decode::system(i, 600, None, &|| true)?;
            let b = Base::new(d.px, Facts { orientation: d.turn.max(1), ..crate::settings::facts(i, true) });
            let raw = raw && b.facts.white.is_some();
            let t = std::time::Instant::now();
            let w = b.auto_white(raw);
            let took = t.elapsed();
            let white = match w {
                Some(w) if raw => Look { white: Some(w), ..Look::default() },
                Some([t, n]) => Look { temperature: t, tint: n, ..Look::default() },
                None => Look::default(),
            };
            let auto = b.auto(&Look::default());
            for (n, l) in [("1", &Look::default()), ("2", &white), ("3", &auto)] {
                let p = b.render(l);
                let rgb: Vec<u8> = p.px.iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
                image::save_buffer(out.join(format!("{}-{n}.png", i.name)), &rgb, p.size[0] as u32, p.size[1] as u32, image::ColorType::Rgb8).unwrap();
            }
            Some(format!("{} {:?} -> {w:?} in {took:.1?}, E {:+.2} C {:+.2} H {:+.2} S {:+.2} W {:+.2} B {:+.2} vibrance {}", i.name, b.facts.white, auto.exposure, auto.contrast, auto.highlights, auto.shadows, auto.whites, auto.blacks, auto.vibrance))
        });
        lines.into_iter().flatten().for_each(|l| println!("{l}"));
    }

    #[test]
    fn automatic_light_keeps_the_scene() {
        let made = |f: &dyn Fn(usize) -> u8| base(Pixels { size: [100, 100], px: (0..10_000).map(|i| Color32::from_gray(f(i))).collect() });
        let dark = |i: usize| (i % 40) as u8;
        // A dark hall with lit things in it stays dark and black stays black.
        let hall = made(&|i| if i % 100 < 6 { 200 + (i % 50) as u8 } else { dark(i) });
        let l = hall.auto(&Look::default());
        assert!(l.exposure <= 0.9 && l.blacks <= 0.0 && l.shadows <= 0.3, "{l:?}");
        // The same without anything bright is simply underexposed.
        let under = made(&dark).auto(&Look::default());
        assert!(under.exposure >= 1.0 && under.exposure > l.exposure, "{under:?}");
        // White walls stay white and a blown sky does not turn gray.
        let white = made(&|i| 200 + (i % 50) as u8);
        assert!(white.auto(&Look::default()).exposure >= -0.4);
        let sky = made(&|i| if i < 3000 { 255 } else { 30 + (i % 120) as u8 });
        let l = sky.auto(&Look::default());
        assert!(sky.render(&l).px[0].r() >= 245, "{l:?} {:?}", sky.render(&l).px[0]);
    }

    #[test]
    fn automatic_white_and_vibrance() {
        // Gray stripes with some color among them, in a warm light.
        let px = |k: [f32; 3]| (0..90 * 60).map(|i| {
            let v = 40.0 + ((i % 90) / 6 * 37 % 150) as f32;
            let c = if i % 90 < 10 { [v, v * 0.6, v * 0.5] } else { [v; 3] };
            let c: [u8; 3] = std::array::from_fn(|n| (c[n] * k[n]) as u8);
            Color32::from_rgb(c[0], c[1], c[2])
        }).collect();
        let warm = Pixels { size: [90, 60], px: px([1.1, 1.0, 0.85]) };
        let off = |p: &Pixels| { let m = mean(p); (m[0] - m[2]).abs() };
        let b = base(warm.clone());
        let [t, n] = b.auto_white(false).unwrap();
        assert!(t < 0.0, "{t} {n}");
        assert!(off(&b.render(&Look { temperature: t, tint: n, ..Look::default() })) < off(&warm) * 0.75);
        let raw = Base::new(warm, Facts { orientation: 1, white: Some([5000.0, 5.0]) });
        assert!(raw.auto_white(true).unwrap()[0] < 5000.0);
        // Gray stays gray, nothing to judge by means no answer.
        let gray = base(Pixels { size: [90, 60], px: (0..90 * 60).map(|i| Color32::from_gray((i % 200) as u8 + 20)).collect() });
        let [t, n] = gray.auto_white(false).unwrap();
        assert!(t.abs() <= 0.03 && n.abs() <= 0.03, "{t} {n}");
        assert_eq!(gray.auto(&Look::default()).vibrance, 0.0);
        assert!(base(Pixels { size: [40, 40], px: vec![Color32::WHITE; 1600] }).auto_white(false).is_none());
        // Colors set by the user stay.
        let b = base(photo(90, 60));
        assert_eq!(b.auto(&Look { vibrance: 0.4, ..Look::default() }).vibrance, 0.4);
        assert_eq!(b.auto(&Look { saturation: -0.3, ..Look::default() }).vibrance, 0.0);
        assert!((0.0..=0.2).contains(&b.auto(&Look::default()).vibrance));
    }

    #[test]
    fn white_from_a_gray_place() {
        let gray = |c: Color32| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        let p = Pixels { size: [20, 20], px: vec![Color32::from_rgb(140, 128, 112); 400] };
        let [t, n] = base(p.clone()).neutral([0.5, 0.5], false).unwrap();
        let out = base(p.clone()).render(&Look { temperature: t, tint: n, ..Look::default() });
        assert!(gray(out.px[0]) < 6, "{:?} {t} {n}", out.px[0]);
        let raw = Base::new(p, Facts { orientation: 1, white: Some([5000.0, 5.0]) });
        let white = raw.neutral([0.5, 0.5], true).unwrap();
        assert!(white[0] < 5000.0);
        assert!(gray(raw.render(&Look { white: Some(white), ..Look::default() }).px[0]) < 8);
        let p = Pixels { size: [20, 20], px: vec![Color32::WHITE; 400] };
        assert!(base(p).neutral([0.5, 0.5], false).is_none());
    }

    #[test]
    fn sliders_go_the_right_way() {
        let b = base(photo(90, 60));
        let now = mean(&b.px);
        let bright = |l: Look| mean(&b.render(&l)).iter().sum::<f32>() - now.iter().sum::<f32>();
        let z = Look::default;
        assert!(bright(Look { exposure: 1.0, ..z() }) > 20.0 && bright(Look { exposure: -1.0, ..z() }) < -20.0);
        assert!(bright(Look { shadows: 1.0, ..z() }) > 5.0 && bright(Look { highlights: -1.0, ..z() }) < -2.0);
        assert!(bright(Look { whites: 1.0, ..z() }) > 2.0 && bright(Look { blacks: -1.0, ..z() }) < -1.0);
        assert!(bright(Look { vignette: -1.0, ..z() }) < -5.0 && bright(Look { dehaze: 1.0, ..z() }) < -2.0);
        let warm = |l: Look| {
            let m = mean(&b.render(&l));
            m[0] > now[0] && m[2] < now[2]
        };
        assert!(warm(Look { temperature: 0.6, ..z() }));
        let raw = Base::new(photo(90, 60), Facts { orientation: 1, white: Some([5000.0, 10.0]) });
        let m = mean(&raw.render(&Look { white: Some([8000.0, 10.0]), ..z() }));
        assert!(m[0] > now[0] && m[2] < now[2], "a higher temperature should warm the photo");
        let m = mean(&raw.render(&Look { white: Some([5000.0, 60.0]), ..z() }));
        assert!(m[1] < now[1] && m[0] > now[0], "a positive tint should go towards magenta");
        // The same balance the photo was shot with changes nothing.
        assert!(raw.render(&Look { white: Some([5000.0, 10.0]), ..z() }).px.iter().zip(&raw.px.px).all(|(a, b)| a.r().abs_diff(b.r()) <= 1));
        let gray = b.render(&Look { saturation: -1.0, ..z() });
        assert!(gray.px.iter().all(|c| c.r().abs_diff(c.g()) <= 1 && c.g().abs_diff(c.b()) <= 1));
    }

    #[test]
    fn turning_and_flipping() {
        let b = base(photo(60, 40));
        let with = |o: u16| b.render(&Look { shape: Shape { orientation: o, ..Shape::default() }, ..Look::default() });
        // Every orientation gives the same as rotating by the tag in the file.
        for o in 1..=8 {
            let want = b.px.clone().oriented(o);
            let got = with(o);
            assert_eq!(got.size, want.size, "{o}");
            assert!(got.px == want.px, "{o}");
            // Pixels already rotated by the file are not rotated a second time.
            let turned = Base::new(b.px.clone().oriented(o), Facts { orientation: o, white: None });
            assert!(turned.render(&Look::default()).px == want.px);
            let back = Look { shape: Shape { orientation: 1, ..Shape::default() }, ..Look::default() };
            assert!(turned.render(&back).px == b.px.px, "{o}");
            for then in 1..=8 {
                let two = b.px.clone().oriented(o).oriented(then);
                assert!(b.px.clone().oriented(joined(o, then)).px == two.px, "{o} {then}");
            }
        }
    }

    #[test]
    fn crop_matches_lightroom() {
        // Real values from a 7952 × 5304 photo that Lightroom straightened and cropped to 3 : 2.
        let s = Shape { crop: [0.0, 0.033148, 0.970125, 0.955378], angle: -1.32572, ..Shape::default() };
        let size = [7952.0, 5304.0];
        let f = s.frame(size);
        assert!((f.w / f.h - 7952.0 / 5304.0).abs() < 0.001, "{} × {}", f.w, f.h);
        assert!((f.from[1] + f.w * f.x[1]).abs() < 1.5, "the top right corner should lie on the photo edge");
        assert!(s.inside(size));
        assert!(!Shape { angle: -4.0, ..s }.inside(size));
    }

    #[test]
    fn crop_view_and_back() {
        let size = [600.0, 400.0];
        for file in [1, 3, 6, 8] {
            for (orientation, angle) in [(0, 0.0), (1, 7.0), (6, -12.0), (4, 5.0), (7, 3.0)] {
                let s = Shape { crop: [0.3, 0.3, 0.7, 0.75], angle, orientation, ..Shape::default() };
                let v = s.in_view(size, file);
                assert!(v[0] < v[2] && v[1] < v[3]);
                let back = s.with_view(v, size, file);
                assert!(back.crop.iter().zip(&s.crop).all(|(a, b)| (a - b).abs() < 1e-3), "{file} {s:?} {back:?}");
                let t = Shape { crop: WHOLE, ..s }.straighten(angle, &Shape::default(), size);
                assert!(t.inside(size) && t.crop[0] >= 0.0);
                let (a, b) = (t.frame(size), Shape::default().frame(size));
                assert!((a.w / a.h - b.w / b.h).abs() < 0.01);
            }
        }
        // The crop stops at the edge of the photo.
        let s = Shape { crop: [0.2, 0.2, 0.6, 0.6], ..Shape::default() };
        let out = s.towards(Shape { crop: [0.8, 0.2, 1.2, 0.6], ..s }, size);
        assert!((out.crop[2] - 1.0).abs() < 1e-3 && (out.crop[2] - out.crop[0] - 0.4).abs() < 1e-3);
    }

    #[test]
    fn cropping() {
        let b = base(photo(100, 50));
        let crop = |crop, orientation| Look { shape: Shape { crop, orientation, ..Shape::default() }, ..Look::default() };
        let r = b.render(&crop([0.1, 0.2, 0.6, 0.8], 0));
        assert_eq!((r.size, r.px[0]), ([50, 30], b.px.px[10 * 100 + 10]));
        let r = b.render(&crop([0.1, 0.2, 0.6, 0.8], 6));
        assert_eq!((r.size, r.px[0]), ([30, 50], b.px.px[39 * 100 + 10]));
        let c = drag_crop(WHOLE, [true, true, false, false], 0.4, 0.1, Some(1.0));
        assert!((c[2] - c[0] - (c[3] - c[1])).abs() < 1e-5 && c[2] == 1.0 && c[3] == 1.0);
        let moved = drag_crop([0.2, 0.2, 0.5, 0.5], [false; 4], 9.0, -9.0, None);
        assert!((moved[2] - 1.0).abs() < 1e-6 && moved[1].abs() < 1e-6);
        assert_eq!(fit_crop(WHOLE, 0.5), [0.25, 0.0, 0.75, 1.0]);
        for d in [-3.0, -0.3, 0.3, 3.0] {
            for g in [[false, false, true, true], [true, false, false, false], [false, true, false, false]] {
                let c = drag_crop([0.2, 0.3, 0.7, 0.8], g, d, d, Some(1.7));
                assert!(c.iter().all(|f| (-1e-5..=1.00001).contains(f)) && c[0] < c[2] && c[1] < c[3], "{c:?}");
            }
        }
    }

    #[test]
    fn curves_and_colors() {
        let s = Spline::new(&[[0.0, 0.0], [0.5, 0.7], [1.0, 1.0]]).unwrap();
        assert!((s.at(0.5) - 0.7).abs() < 1e-5 && s.at(0.0) == 0.0 && (s.at(1.0) - 1.0).abs() < 1e-5);
        assert!((0..100).all(|i| s.at(i as f32 / 100.0) <= s.at((i + 1) as f32 / 100.0) + 1e-6));
        assert!(Spline::new(&[[0.0, 0.0], [1.0, 1.0]]).is_none() && Spline::new(&[[0.5, 0.0], [0.5, 1.0]]).is_none());
        for h in [0.0, 25.0, 100.0, 190.0, 300.0, 359.0] {
            let c = from_hue(h, 0.8, 0.5);
            let m = c[0].max(c[1]).max(c[2]);
            assert!((hue_of(c, m, 0.5) - h).abs() < 0.1, "{h}");
        }
        let mut x = Extra::default();
        x.bands[1][0] = -1.0;
        let c = x.apply([0.8, 0.2, 0.2]);
        assert!((c[0] - c[1]).abs() < 0.01, "red without saturation is gray");
        let blue = x.apply([0.2, 0.2, 0.8]);
        assert!((blue[2] - 0.8).abs() < 0.01, "blue is not affected");
    }
}
