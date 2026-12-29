//! Color tables: film looks from .cube files, and the colors the camera gave its own JPEG, learned from the preview
//! inside the RAW.

use crate::color::Cube;
use crate::decode::{self, Kind};
use crate::mac::Pixels;
use crate::presets;
use crate::scan::Item;
use eframe::egui::Color32;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type Rgb = [f32; 3];

fn times(m: &[[f32; 3]; 3], v: Rgb) -> Rgb {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn linear(e: f32) -> f32 {
    if e <= 0.04045 { e / 12.92 } else { ((e + 0.055) / 1.055).powf(2.4) }
}

fn encoded(l: f32) -> f32 {
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

// ---------------------------------------------------------------- colors of the camera

/// Points of one curve and the side of the grid of finer changes.
const POINTS: usize = 17;
const SIDE: usize = 7;
/// A step of the grid, as part of the whole range.
const STEP: f32 = 1.0 / 400.0;

/// Turns the colors macOS develops into those of the camera. Small enough to be kept with the photo.
#[derive(Clone, PartialEq, Debug)]
pub struct Match {
    curves: [[u8; POINTS]; 3],
    grid: Vec<[i8; 3]>,
}

impl Match {
    fn curve(&self, i: usize, x: f32) -> f32 {
        let p = x.clamp(0.0, 1.0) * (POINTS - 1) as f32;
        let n = (p as usize).min(POINTS - 2);
        let (a, b) = (self.curves[i][n] as f32, self.curves[i][n + 1] as f32);
        (a + (b - a) * (p - n as f32)) / 255.0
    }

    fn apply(&self, c: Rgb) -> Rgb {
        let mut out: Rgb = std::array::from_fn(|i| self.curve(i, c[i]));
        for (n, w) in corners(c) {
            out = std::array::from_fn(|i| out[i] + self.grid[n][i] as f32 * STEP * w);
        }
        out.map(|v| v.clamp(0.0, 1.0))
    }

    /// As a line of text for the settings.
    pub fn text(&self) -> String {
        let all = self.curves.iter().flatten().copied().chain(self.grid.iter().flatten().map(|v| *v as u8));
        all.map(|b| format!("{b:02x}")).collect()
    }

    pub fn parse(text: &str) -> Option<Self> {
        let b: Vec<u8> = text.trim().as_bytes().chunks(2).map(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()).collect::<Option<_>>()?;
        if b.len() != 3 * (POINTS + SIDE * SIDE * SIDE) {
            return None;
        }
        let (c, g) = b.split_at(3 * POINTS);
        Some(Self {
            curves: std::array::from_fn(|i| std::array::from_fn(|k| c[i * POINTS + k])),
            grid: g.as_chunks::<3>().0.iter().map(|v| v.map(|b| b as i8)).collect(),
        })
    }
}

/// Points of the grid around a color and their weights.
fn corners(c: Rgb) -> [(usize, f32); 8] {
    let p = c.map(|v| v.clamp(0.0, 1.0) * (SIDE - 1) as f32);
    let i = p.map(|v| (v as usize).min(SIDE - 2));
    std::array::from_fn(|k| {
        let on = [k & 1, k >> 1 & 1, k >> 2];
        let w: f32 = (0..3).map(|a| { let f = p[a] - i[a] as f32; if on[a] == 1 { f } else { 1.0 - f } }).product();
        (((i[2] + on[2]) * SIDE + i[1] + on[1]) * SIDE + i[0] + on[0], w)
    })
}

/// The same places of both pictures: average colors of small squares without edges, where a slight shift does no harm.
fn pairs(a: &Pixels, b: &Pixels) -> Vec<(Rgb, Rgb)> {
    const ACROSS: usize = 260;
    let [w, h] = a.size;
    let long = w.max(h).max(1);
    let (nx, ny) = ((w * ACROSS / long).max(1), (h * ACROSS / long).max(1));
    // Mean color of a square and how much it changes inside.
    let mean = |p: &Pixels, x: usize, y: usize| {
        let [w, h] = p.size;
        let (x0, x1) = (x * w / nx, ((x + 1) * w / nx).min(w));
        let (y0, y1) = (y * h / ny, ((y + 1) * h / ny).min(h));
        let (mut s, mut lo, mut hi, mut n) = ([0.0f32; 3], 255u8, 0u8, 0.0f32);
        for r in y0..y1 {
            for c in &p.px[r * w + x0..r * w + x1] {
                (s[0], s[1], s[2]) = (s[0] + c.r() as f32, s[1] + c.g() as f32, s[2] + c.b() as f32);
                (lo, hi, n) = (lo.min(c.g()), hi.max(c.g()), n + 1.0);
            }
        }
        (s.map(|v| v / n.max(1.0) / 255.0), (hi.saturating_sub(lo)) as f32 / 255.0)
    };
    let mut all = Vec::with_capacity(nx * ny);
    for y in 0..ny {
        for x in 0..nx {
            let ((p, da), (q, db)) = (mean(a, x, y), mean(b, x, y));
            all.push((da.max(db), p, q));
        }
    }
    // A photo full of detail has no calm places, the calmest half has to do.
    let mut calm: Vec<f32> = all.iter().map(|a| a.0).collect();
    calm.sort_by(f32::total_cmp);
    let limit = calm[calm.len() / 2].clamp(0.06, 0.25);
    all.into_iter().filter(|a| a.0 <= limit).map(|(_, p, q)| (p, q)).collect()
}

/// Learns how `from` changes into `to`. `None` when the pictures are not of the same thing.
pub fn learn(from: &Pixels, to: &Pixels) -> Option<Match> {
    let ratio = |p: &Pixels| p.size[0] as f32 / p.size[1].max(1) as f32;
    if (ratio(from) / ratio(to) - 1.0).abs() > 0.015 {
        return None;
    }
    let all = pairs(from, to);
    if all.len() < 500 {
        return None;
    }
    let mut m = Match { curves: std::array::from_fn(|i| curve(&all, i)), grid: vec![[0; 3]; SIDE * SIDE * SIDE] };
    let mut g = vec![[0.0f32; 3]; m.grid.len()];
    let rest: Vec<([(usize, f32); 8], Rgb)> = all.iter().map(|(p, q)| (corners(*p), std::array::from_fn(|i| q[i] - m.curve(i, p[i])))).collect();
    // Every point goes towards what the photo says; where it says nothing, towards its neighbors.
    let hold = all.len() as f32 * 0.0004;
    for _ in 0..60 {
        let mut sum = vec![([0.0f32; 3], 0.0f32); g.len()];
        for (at, r) in &rest {
            let now = at.iter().fold([0.0f32; 3], |s, (n, w)| std::array::from_fn(|i| s[i] + g[*n][i] * w));
            // Single places that do not fit (a moved leaf) should not pull much.
            let miss: Rgb = std::array::from_fn(|i| (r[i] - now[i]).clamp(-0.08, 0.08));
            for (n, w) in at {
                let s = &mut sum[*n];
                s.0 = std::array::from_fn(|i| s.0[i] + (miss[i] + g[*n][i]) * w);
                s.1 += w;
            }
        }
        let was = g.clone();
        for (n, s) in sum.iter().enumerate() {
            let at = [n % SIDE, n / SIDE % SIDE, n / SIDE / SIDE];
            let (mut near, mut k) = ([0.0f32; 3], 0.0f32);
            for (a, step) in [1, SIDE, SIDE * SIDE].into_iter().enumerate() {
                for m in [(at[a] > 0).then(|| n - step), (at[a] + 1 < SIDE).then(|| n + step)].into_iter().flatten() {
                    near = std::array::from_fn(|i| near[i] + was[m][i]);
                    k += 1.0;
                }
            }
            // Far from known colors the change fades away.
            g[n] = std::array::from_fn(|i| (s.0[i] + near[i] / k * 0.97 * hold) / (s.1 + hold));
        }
    }
    m.grid = g.iter().map(|v| v.map(|v| (v / STEP).round().clamp(-127.0, 127.0) as i8)).collect();
    Some(m)
}

/// One rising curve through the average of what a channel becomes.
fn curve(all: &[(Rgb, Rgb)], i: usize) -> [u8; POINTS] {
    let mut sum = [(0.0f32, 0.0f32); POINTS];
    for (p, q) in all {
        // Gray places say most about the curve, vivid ones are a matter of the grid.
        let vivid = p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]);
        let k = (-vivid * 6.0).exp();
        let at = p[i] * (POINTS - 1) as f32;
        let n = (at as usize).min(POINTS - 2);
        for (n, w) in [(n, 1.0 - at + n as f32), (n + 1, at - n as f32)] {
            sum[n].0 += (q[i] - p[i]) * w * k;
            sum[n].1 += w * k;
        }
    }
    let hold = all.len() as f32 * 0.0005;
    // Black and white stay, points without data take a line between their neighbors.
    let mut v = [0.0f32; POINTS];
    for _ in 0..400 {
        for n in 0..POINTS {
            let (a, b) = (if n > 0 { v[n - 1] } else { 0.0 }, if n + 1 < POINTS { v[n + 1] } else { 0.0 });
            v[n] = (sum[n].0 + (a + b) * 0.5 * hold) / (sum[n].1 + hold);
        }
    }
    let mut last = 0.0f32;
    std::array::from_fn(|n| {
        last = (n as f32 / (POINTS - 1) as f32 + v[n]).clamp(last, 1.0);
        (last * 255.0).round() as u8
    })
}

/// Colors of the preview the camera saved in the RAW. `None` when there is no usable one.
pub fn camera(i: &Item) -> Option<Match> {
    if i.kind != Kind::Raw || i.ext == "dng" {
        return None;
    }
    let to = decode::own_preview(i, 1000)?;
    let from = decode::system(i, 1000, None, &|| true)?.px;
    learn(&from, &to)
}

/// Gives the picture the colors of the camera.
pub fn repaint(px: &mut Pixels, m: &Arc<Match>) {
    type Kept = (Arc<Match>, Arc<Cube>);
    static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
    let known = KEPT.lock().ok().and_then(|k| k.iter().find(|k| k.0 == *m).map(|k| k.1.clone()));
    let cube = known.unwrap_or_else(|| {
        let c = Arc::new(Cube::made(|c| m.apply(c)));
        if let Ok(mut k) = KEPT.lock() {
            if k.len() >= 6 {
                k.remove(0);
            }
            k.push((m.clone(), c.clone()));
        }
        c
    });
    let change = |part: &mut [Color32]| {
        for c in part {
            let v = cube.apply([c.r(), c.g(), c.b()].map(|v| v as f32 / 255.0)).map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            *c = Color32::from_rgb(v[0], v[1], v[2]);
        }
    };
    // Small thumbnails already run on several threads elsewhere.
    if px.px.len() < 400_000 {
        return change(&mut px.px);
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let part = px.px.len().div_ceil(threads);
    std::thread::scope(|s| {
        for p in px.px.chunks_mut(part) {
            s.spawn(|| change(p));
        }
    });
}

// ---------------------------------------------------------------- film looks

/// A film look on a photo: the .cube file by its place in the folder with presets, and how much of it.
#[derive(Clone, PartialEq, Debug)]
pub struct Film {
    pub name: Arc<str>,
    pub strength: f32,
}

type Names = Arc<Vec<Arc<str>>>;
static ALL: Mutex<Option<Names>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);
/// Tables that were used lately; a file that can't be used is remembered too.
type Tables = Vec<(Arc<str>, Result<Arc<Cube>, Bad>)>;
static TABLES: Mutex<Tables> = Mutex::new(Vec::new());

/// Why a look can't be shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bad {
    Missing,
    Broken,
    /// Made for a video format whose recording Blesk doesn't know.
    Log,
}

/// Names of all looks, sorted; read in the background, `ready` is called afterwards.
pub fn all(ready: impl FnOnce() + Send + 'static) -> Names {
    if let Some(l) = ALL.lock().ok().and_then(|l| l.clone()) {
        return l;
    }
    if !BUSY.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(d) = presets::folder() {
                gather(&d, "", 0, &mut out);
            }
            out.sort_by_key(|n| n.to_lowercase());
            if let Ok(mut all) = ALL.lock() {
                *all = Some(Arc::new(out));
            }
            BUSY.store(false, Ordering::SeqCst);
            ready();
        });
    }
    Names::default()
}

fn gather(dir: &Path, before: &str, depth: usize, out: &mut Vec<Arc<str>>) {
    let Ok(files) = std::fs::read_dir(dir) else { return };
    for f in files.flatten().map(|f| f.path()) {
        let Some(name) = f.file_stem().and_then(|n| n.to_str()).filter(|n| !n.starts_with('.')) else { continue };
        if f.is_dir() {
            if let Some(whole) = f.file_name().and_then(|n| n.to_str()).filter(|_| depth < 3) {
                gather(&f, &format!("{before}{whole}/"), depth + 1, out);
            }
        } else if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("cube")) && out.len() < 2000 {
            out.push(format!("{before}{name}").into());
        }
    }
}

/// The folder may have changed.
pub fn refresh() {
    if let Ok(mut all) = ALL.lock() {
        *all = None;
    }
    if let Ok(mut t) = TABLES.lock() {
        t.clear();
    }
}

fn file(name: &str) -> Option<PathBuf> {
    // The name comes from the photo's settings, it must not lead out of the folder.
    if name.is_empty() || !Path::new(name).components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let base = presets::folder()?.join(name);
    ["cube", "CUBE", "Cube"].into_iter().map(|e| { let mut p = base.clone().into_os_string(); p.push("."); p.push(e); PathBuf::from(p) }).find(|p| p.is_file())
}

pub fn table(name: &Arc<str>) -> Result<Arc<Cube>, Bad> {
    if let Some(c) = TABLES.lock().ok().and_then(|t| t.iter().find(|t| t.0 == *name).map(|t| t.1.clone())) {
        return c;
    }
    // A missing file may come back any time.
    let f = file(name).ok_or(Bad::Missing)?;
    let made = std::fs::metadata(&f)
        .ok()
        .filter(|m| m.len() < 40 << 20)
        .and_then(|_| std::fs::read(&f).ok())
        .and_then(|b| Table::parse(&String::from_utf8_lossy(&b)))
        .ok_or(Bad::Broken)
        .and_then(|t| t.cube(name).map(Arc::new));
    if let Ok(mut t) = TABLES.lock() {
        if t.len() >= 12 {
            drop(t.remove(0));
        }
        t.push((name.clone(), made.clone()));
    }
    made
}

/// Contents of a .cube file.
struct Table {
    title: String,
    /// One curve for each channel instead of a cube.
    flat: bool,
    side: usize,
    from: Rgb,
    to: Rgb,
    v: Vec<Rgb>,
}

impl Table {
    fn parse(text: &str) -> Option<Self> {
        let mut t = Table { title: String::new(), flat: false, side: 0, from: [0.0; 3], to: [1.0; 3], v: Vec::new() };
        for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (key, rest) = l.split_once(char::is_whitespace)?;
            let three = |s: &str| {
                let mut n = s.split_whitespace().map(|n| n.parse::<f32>().ok().filter(|n| n.is_finite()));
                Some([n.next()??, n.next()??, n.next()??])
            };
            match key {
                "TITLE" => t.title = rest.trim().trim_matches('"').to_owned(),
                "LUT_3D_SIZE" | "LUT_1D_SIZE" => {
                    if t.side > 0 {
                        return None;
                    }
                    t.flat = key == "LUT_1D_SIZE";
                    t.side = rest.trim().parse().ok().filter(|n| (2..=if t.flat { 65_536 } else { 129 }).contains(n))?;
                }
                "DOMAIN_MIN" => t.from = three(rest)?,
                "DOMAIN_MAX" => t.to = three(rest)?,
                "LUT_3D_INPUT_RANGE" | "LUT_1D_INPUT_RANGE" => {
                    let mut n = rest.split_whitespace().map(|n| n.parse::<f32>().ok());
                    (t.from, t.to) = ([n.next()??; 3], [n.next()??; 3]);
                }
                _ if key.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
                _ => t.v.push(three(l)?),
            }
        }
        let n = if t.flat { t.side } else { t.side.pow(3) };
        (t.side > 0 && t.v.len() == n && (0..3).all(|i| t.to[i] > t.from[i])).then_some(t)
    }

    fn at(&self, c: Rgb) -> Rgb {
        let top = (self.side - 1) as f32;
        let p: Rgb = std::array::from_fn(|i| ((c[i] - self.from[i]) / (self.to[i] - self.from[i])).clamp(0.0, 1.0) * top);
        let i = p.map(|v| (v as usize).min(self.side - 2));
        let f: Rgb = std::array::from_fn(|k| p[k] - i[k] as f32);
        if self.flat {
            return std::array::from_fn(|k| self.v[i[k]][k] + (self.v[i[k] + 1][k] - self.v[i[k]][k]) * f[k]);
        }
        let mut out = [0.0; 3];
        for k in 0..8 {
            let on = [k & 1, k >> 1 & 1, k >> 2];
            let w: f32 = (0..3).map(|a| if on[a] == 1 { f[a] } else { 1.0 - f[a] }).product();
            let v = &self.v[((i[2] + on[2]) * self.side + i[1] + on[1]) * self.side + i[0] + on[0]];
            out = std::array::from_fn(|a| out[a] + v[a] * w);
        }
        out
    }

    /// The change in the colors Blesk works with.
    fn cube(&self, name: &str) -> Result<Cube, Bad> {
        let plain = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        let known = |s: &str| Log::of(&plain(s));
        let log = known(name.rsplit('/').next().unwrap_or(name)).or_else(|| known(&self.title));
        let y = |v: f32| { let c = self.at([v; 3]); c[0] * 0.21 + c[1] * 0.72 + c[2] * 0.07 };
        // A look for a photo does not change the middle grays this steeply.
        if log.is_none() && y(0.55) - y(0.35) > 0.2 * 1.9 {
            return Err(Bad::Log);
        }
        let wide = space(P3);
        let (to, back) = (log.as_ref().map_or(inverse(&space(SRGB)), |l| inverse(&space(l.space()))), joined(&inverse(&wide), &space(SRGB)));
        let to = joined(&to, &wide);
        Ok(Cube::made(|c| {
            let c = match &log {
                Some(l) => times(&to, c.map(|v| scene(linear(v)))).map(|v| l.record(v)),
                None => times(&to, c.map(linear)).map(|v| encoded(v.clamp(0.0, 1.0))),
            };
            times(&back, self.at(c).map(|v| linear(v.clamp(0.0, 1.0)))).map(|v| encoded(v.clamp(0.0, 1.0)))
        }))
    }
}

/// Recordings of video cameras that film looks are often made for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Log {
    Fuji,
    Fuji2,
    Sony3,
}

impl Log {
    fn of(name: &str) -> Option<Self> {
        if name.contains("flog2c") {
            return None;
        }
        [("flog2", Log::Fuji2), ("flog", Log::Fuji), ("slog3", Log::Sony3)].into_iter().find(|(n, _)| name.contains(n)).map(|l| l.1)
    }

    fn space(self) -> Primaries {
        match self {
            Log::Fuji | Log::Fuji2 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]],
            Log::Sony3 => [[0.766, 0.275], [0.225, 0.800], [0.089, -0.087]],
        }
    }

    /// The recorded value for light from the scene, by the makers' own descriptions.
    fn record(self, x: f32) -> f32 {
        let fuji = |[a, b, c, d, e, f, cut]: [f32; 7]| if x >= cut { c * (a * x + b).log10() + d } else { e * x + f };
        match self {
            Log::Fuji => fuji([0.555_556, 0.009_468, 0.344_676, 0.790_453, 8.735_631, 0.092_864, 0.000_89]),
            Log::Fuji2 => fuji([5.555_556, 0.064_829, 0.245_281, 0.384_316, 8.799_461, 0.092_864, 0.000_889]),
            Log::Sony3 if x >= 0.011_25 => (420.0 + ((x + 0.01) / 0.19).log10() * 261.5) / 1023.0,
            Log::Sony3 => (x * (171.210_3 - 95.0) / 0.011_25 + 95.0) / 1023.0,
        }
    }
}

/// Light in the scene that a finished photo shows as `x`: the contrast of usual developing taken back.
/// Middle gray stays where it is.
fn scene(x: f32) -> f32 {
    const POWER: f32 = 1.6;
    let gray = 0.18f32;
    let k = gray.powf(POWER) * (1.0 - gray) / gray;
    let x = x.clamp(0.0, 0.985);
    (k * x / (1.0 - x)).powf(1.0 / POWER)
}

type Primaries = [[f32; 2]; 3];
type Matrix = [[f32; 3]; 3];
const SRGB: Primaries = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]];
const P3: Primaries = [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06]];

/// Matrix from linear colors to XYZ; white is daylight (D65) everywhere.
fn space(p: Primaries) -> Matrix {
    let xyz = p.map(|[x, y]| [x / y, 1.0, (1.0 - x - y) / y]);
    let m: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| xyz[c][r]));
    let (x, y) = (0.3127, 0.3290);
    let k = times(&inverse(&m), [x / y, 1.0, (1.0 - x - y) / y]);
    std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] * k[c]))
}

fn joined(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn inverse(m: &Matrix) -> Matrix {
    let part = |r: usize, c: usize| {
        let (a, b, d, e) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[a][d] * m[b][e] - m[a][e] * m[b][d]
    };
    let whole = (0..3).map(|c| m[0][c] * part(0, c)).sum::<f32>();
    std::array::from_fn(|r| std::array::from_fn(|c| part(c, r) / whole))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Rgb, b: Rgb, by: f32) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < by)
    }

    const SOME: [Rgb; 6] = [[0.02, 0.02, 0.02], [0.46, 0.46, 0.46], [0.9, 0.9, 0.9], [0.6, 0.45, 0.35], [0.3, 0.45, 0.7], [0.35, 0.5, 0.25]];

    fn file_of(title: &str, f: impl Fn(Rgb) -> Rgb) -> String {
        let n = 33;
        let mut t = format!("# made up\nTITLE \"{title}\"\nLUT_3D_SIZE {n}\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1\n\n");
        for i in 0..n * n * n {
            let c = f([i % n, i / n % n, i / n / n].map(|v| v as f32 / (n - 1) as f32));
            t += &format!("{:.6} {:.6} {:.6}\n", c[0], c[1], c[2]);
        }
        t
    }

    #[test]
    fn spaces_match_known_numbers() {
        let m = joined(&inverse(&space(P3)), &space(SRGB));
        assert!(near(m[0], [0.822_46, 0.177_54, 0.0], 2e-4) && near(m[2], [0.017_08, 0.072_4, 0.910_52], 2e-4), "{m:?}");
        for (l, gray) in [(Log::Fuji, 0.459), (Log::Fuji2, 0.391), (Log::Sony3, 0.4105)] {
            assert!((l.record(0.18) - gray).abs() < 0.002, "{l:?} {}", l.record(0.18));
        }
        assert!((scene(0.18) - 0.18).abs() < 1e-4 && scene(0.0) == 0.0 && scene(1.0) > 2.0);
    }

    #[test]
    fn table_that_changes_nothing() {
        let c = Table::parse(&file_of("Plain", |c| c)).unwrap().cube("Plain").unwrap_or_else(|e| panic!("{e:?}"));
        for v in SOME {
            assert!(near(c.apply(v), v, 0.006), "{v:?} {:?}", c.apply(v));
        }
        // Red goes first in the file.
        let c = Table::parse(&file_of("Red", |c| [c[0] * 0.5, c[1], c[2]])).unwrap().cube("Red").unwrap_or_else(|e| panic!("{e:?}"));
        let v = c.apply([0.8; 3]);
        assert!(v[0] < 0.55 && v[2] > 0.75, "{v:?}");
        let flat = Table::parse("LUT_1D_SIZE 3\n0 0 0\n0.7 0.5 0.5\n1 1 1\n").unwrap();
        assert!(near(flat.at([0.5, 0.25, 1.0]), [0.7, 0.25, 1.0], 1e-5));
    }

    /// A look for a video recording: the usual developing of the recording must leave the photo as it was.
    #[test]
    fn table_for_a_recording() {
        for (l, name) in [(Log::Fuji, "XT_FLog_FGamut_to_LOOK_BT.709"), (Log::Fuji2, "F-Log2 look"), (Log::Sony3, "S-Log3 look")] {
            // The recorded value back to light, by halving.
            let light = |v: f32| {
                let (mut a, mut b) = (0.0f32, 40.0f32);
                for _ in 0..40 {
                    let m = (a + b) * 0.5;
                    if l.record(m) < v { a = m } else { b = m }
                }
                a
            };
            let to = joined(&inverse(&space(SRGB)), &space(l.space()));
            let shown = |x: f32| { let k = 0.18f32.powf(1.6) * 0.82 / 0.18; let p = x.max(0.0).powf(1.6); p / (p + k) };
            let text = file_of("", |c| times(&to, c.map(light)).map(|v| encoded(shown(v))));
            let c = Table::parse(&text).unwrap().cube(name).unwrap_or_else(|e| panic!("{e:?}"));
            for v in &SOME[..3] {
                assert!(near(c.apply(*v), *v, 0.03), "{name} {v:?} {:?}", c.apply(*v));
            }
            for v in &SOME[3..] {
                assert!(near(c.apply(*v), *v, 0.09), "{name} {v:?} {:?}", c.apply(*v));
            }
            assert_eq!(Table::parse(&text).unwrap().cube("Unknown").err(), Some(Bad::Log));
        }
    }

    #[test]
    fn bad_files_are_refused() {
        for t in ["", "LUT_3D_SIZE 2\n0 0 0\n", "LUT_3D_SIZE 999\n", "LUT_1D_SIZE 2\n0 0 0\nx 1 1\n", "LUT_1D_SIZE 2\n0 0 0\nNaN 1 1\n", "junk"] {
            assert!(Table::parse(t).is_none(), "{t}");
        }
        assert!(file("../secret").is_none() && file("/etc/passwd").is_none() && file("").is_none());
    }

    #[test]
    fn learns_colors_of_the_camera() {
        let (w, h) = (600, 400);
        let from = Pixels { size: [w, h], px: (0..w * h).map(|i| {
            let (x, y) = (i % w / 25, i / w / 25);
            Color32::from_rgb((x * 10) as u8, ((x * 7 + y * 5) % 230) as u8, (y * 14) as u8)
        }).collect() };
        let warm = |c: Rgb| [c[0].powf(0.8), c[1] * 0.95 + 0.02, c[2] * c[2] * 0.5 + c[2] * 0.4];
        let change = |c: &Color32| { let v = warm([c.r(), c.g(), c.b()].map(|v| v as f32 / 255.0)).map(|v| (v * 255.0) as u8); Color32::from_rgb(v[0], v[1], v[2]) };
        let to = Pixels { size: [w, h], px: from.px.iter().map(change).collect() };
        let m = Arc::new(learn(&from, &to).unwrap());
        let mut made = from.clone();
        repaint(&mut made, &m);
        let miss = made.px.iter().zip(&to.px).map(|(a, b)| a.r().abs_diff(b.r()).max(a.g().abs_diff(b.g())).max(a.b().abs_diff(b.b())) as f32).sum::<f32>() / (w * h) as f32;
        assert!(miss < 4.0, "{miss}");
        assert_eq!(Match::parse(&m.text()).as_ref(), Some(&*m));
        assert!(Match::parse("12zz").is_none() && Match::parse("ščť").is_none());
        // A preview of another shape is not the same picture.
        assert!(learn(&from, &Pixels { size: [400, 400], px: to.px[..160_000].to_vec() }).is_none());
    }

    /// On real photos: `RAWS=<folder> OUT=<folder> cargo test --release camera_colors -- --ignored --nocapture`. Only reads.
    #[test]
    #[ignore]
    fn camera_colors_of_real_photos() {
        let out = PathBuf::from(std::env::var_os("OUT").unwrap());
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("RAWS").unwrap())).unwrap();
        let raw: Vec<_> = l.items.iter().filter(|i| i.kind == Kind::Raw).cloned().collect();
        let some: Vec<_> = raw.iter().step_by((raw.len() / 40).max(1)).cloned().collect();
        let lines = crate::kit::spread(&some, |i| {
            let from = decode::system(i, 1000, None, &|| true)?.px;
            let to = decode::own_preview(i, 1000)?;
            let t = std::time::Instant::now();
            let Some(m) = learn(&from, &to) else { return Some(format!("{} refused {:?} {:?}", i.name, from.size, to.size)) };
            let t = t.elapsed();
            let cube = Cube::made(|c| m.apply(c));
            let all = pairs(&from, &to);
            let miss = |f: &dyn Fn(Rgb) -> Rgb| {
                let mut v: Vec<f32> = all.iter().map(|(p, q)| { let c = f(*p); (0..3).map(|i| (c[i] - q[i]).abs()).sum::<f32>() / 3.0 * 255.0 }).collect();
                v.sort_by(f32::total_cmp);
                (v.iter().sum::<f32>() / v.len() as f32, v[v.len() * 95 / 100])
            };
            let (a, b) = (miss(&|c| c), miss(&|c| cube.apply(c)));
            let mut now = from.clone();
            for c in &mut now.px {
                let v = cube.apply([c.r(), c.g(), c.b()].map(|v| v as f32 / 255.0)).map(|v| (v * 255.0).round() as u8);
                *c = Color32::from_rgb(v[0], v[1], v[2]);
            }
            for (n, p) in [("1from", &from), ("2made", &now), ("3camera", &to)] {
                let rgba: Vec<u8> = p.px.iter().flat_map(|c| c.to_array()).collect();
                image::save_buffer(out.join(format!("{}-{n}.png", i.name)), &rgba, p.size[0] as u32, p.size[1] as u32, image::ColorType::Rgba8).unwrap();
            }
            Some(format!("{} {:.0?} mean {:.1} -> {:.1}, worst 5 % {:.1} -> {:.1}", i.name, t, a.0, b.0, a.1, b.1))
        });
        lines.into_iter().flatten().for_each(|l| println!("{l}"));
    }
}
