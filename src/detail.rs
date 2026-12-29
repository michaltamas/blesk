//! Sharpening, noise reduction and grain. macOS sharpens and cleans a RAW a little while developing it;
//! everything here is on top of that.

use crate::mac::Pixels;
use eframe::egui::Color32;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fine {
    /// All from 0 to 1; zeros change nothing.
    pub sharp: f32,
    /// In pixels of the full photo, 0.5 to 3.
    pub radius: f32,
    /// Sharpen only edges and leave smooth places alone.
    pub edges: f32,
    pub noise: f32,
    pub color: f32,
    pub grain: f32,
    /// Size of the grains.
    pub size: f32,
}

impl Default for Fine {
    fn default() -> Self {
        Self { sharp: 0.0, radius: 1.0, edges: 0.0, noise: 0.0, color: 0.0, grain: 0.0, size: 0.25 }
    }
}

/// Below this share of the full size there is nothing left to sharpen or clean.
const WORTH: f32 = 0.25;
/// How strong noise of strength 1 is in the individual levels.
const LEVEL: [f32; 4] = [0.89, 0.2, 0.086, 0.041];
/// Noise of a developed photo is not pure, neighbors share it; the coarser levels hold more of it.
const COARSE: [f32; 4] = [1.0, 1.7, 2.4, 3.2];

fn luma(c: [f32; 3]) -> f32 {
    c[0] * 0.2627 + c[1] * 0.678 + c[2] * 0.0593
}

fn float(c: Color32) -> [f32; 3] {
    [c.r(), c.g(), c.b()].map(|b| b as f32 / 255.0)
}

/// Picture with sharpening and noise reduction; `None` when there is nothing to do.
/// `scale` is the size of the picture against the full photo.
pub fn apply(p: &Pixels, f: &Fine, scale: f32) -> Option<Pixels> {
    if (f.sharp, f.noise, f.color) == (0.0, 0.0, 0.0) || scale < WORTH {
        return None;
    }
    let [w, h] = p.size;
    if w < 8 || h < 8 {
        return None;
    }
    let noise = strength(p);
    let mut out = vec![Color32::BLACK; w * h];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let part = h.div_ceil(threads * 3).max(48);
    let strips = std::sync::Mutex::new(out.chunks_mut(part * w).enumerate());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let Some((n, out)) = strips.lock().ok().and_then(|mut s| s.next()) else { return };
                    strip(p, f, scale.min(1.0), noise, n * part, out);
                }
            });
        }
    });
    Some(Pixels { size: p.size, px: out })
}

/// How much noise the photo has: in brightness and in both color differences.
fn strength(p: &Pixels) -> [f32; 3] {
    let [w, h] = p.size;
    let step = ((w * h) as f32 / 60_000.0).sqrt().max(1.0) as usize;
    let mut all = [const { Vec::new() }; 3];
    for y in (1..h - 1).step_by(step) {
        for x in (1..w - 1).step_by(step) {
            let mut sum = [0.0f32; 3];
            for (j, row) in [[1.0, -2.0, 1.0], [-2.0, 4.0, -2.0], [1.0, -2.0, 1.0]].iter().enumerate() {
                for (i, k) in row.iter().enumerate() {
                    let c = float(p.px[(y + j - 1) * w + x + i - 1]);
                    let l = luma(c);
                    sum = [sum[0] + k * l, sum[1] + k * (c[2] - l), sum[2] + k * (c[0] - l)];
                }
            }
            all.iter_mut().zip(sum).for_each(|(a, s)| a.push(s.abs()));
        }
    }
    all.map(|mut v| {
        let at = v.len() / 2;
        (*v.select_nth_unstable_by(at, f32::total_cmp).1 / 0.6745 / 6.0).clamp(0.7 / 255.0, 0.08)
    })
}

/// One smoothing with holes of `step` pixels between the samples.
fn smooth(src: &[f32], out: &mut [f32], tmp: &mut [f32], w: usize, step: usize) {
    const K: [f32; 3] = [0.375, 0.25, 0.0625];
    let h = src.len() / w;
    for (a, t) in src.chunks_exact(w).zip(tmp.chunks_exact_mut(w)) {
        let edge = (2 * step).min(w);
        let slow = |x: usize| {
            let at = |d: isize| a[x.saturating_add_signed(d * step as isize).min(w - 1)];
            K[0] * a[x] + K[1] * (at(-1) + at(1)) + K[2] * (at(-2) + at(2))
        };
        for x in (0..edge).chain((w - edge).max(edge)..w) {
            t[x] = slow(x);
        }
        if w > 4 * step {
            let n = w - 4 * step;
            let (l2, l1, m) = (&a[..n], &a[step..step + n], &a[2 * step..2 * step + n]);
            let (r1, r2) = (&a[3 * step..3 * step + n], &a[4 * step..4 * step + n]);
            for (i, t) in t[2 * step..2 * step + n].iter_mut().enumerate() {
                *t = K[0] * m[i] + K[1] * (l1[i] + r1[i]) + K[2] * (l2[i] + r2[i]);
            }
        }
    }
    for (y, o) in out.chunks_exact_mut(w).enumerate() {
        let row = |d: isize| {
            let y = y.saturating_add_signed(d * step as isize).min(h - 1);
            &tmp[y * w..(y + 1) * w]
        };
        let (a, b, c, d, e) = (row(-2), row(-1), row(0), row(1), row(2));
        for (i, o) in o.iter_mut().enumerate() {
            *o = K[0] * c[i] + K[1] * (b[i] + d[i]) + K[2] * (a[i] + e[i]);
        }
    }
}

/// Small differences are noise and disappear, large ones stay as they are.
#[inline]
fn keep(d: f32, limit: f32) -> f32 {
    if d.abs() <= limit { 0.0 } else { d - limit * limit / d }
}

fn strip(p: &Pixels, f: &Fine, scale: f32, noise: [f32; 3], from: usize, out: &mut [Color32]) {
    let [w, h] = p.size;
    let rows = out.len() / w;
    // The smoothing reaches this far beyond the strip.
    let more = 32;
    let (top, end) = (from.saturating_sub(more), (from + rows + more).min(h));
    let src = &p.px[top * w..end * w];
    let mine = (from - top) * w..(from - top + rows) * w;
    let n = src.len();
    let mut y = vec![0.0f32; n];
    y.iter_mut().zip(src).for_each(|(y, c)| *y = luma(float(*c)));
    let (mut soft, mut tmp) = (vec![0.0f32; n], vec![0.0f32; n]);

    let mut add = vec![0.0f32; mine.len()];
    if f.sharp > 0.0 || f.noise > 0.0 {
        let wide = ((f.radius - 0.5) / 2.5).clamp(0.0, 1.0);
        let gain = [f.sharp * 2.4 * (1.0 - wide * 0.6) * scale, f.sharp * 1.6 * (0.25 + wide) * scale, 0.0];
        let mut now = y.clone();
        let mut detail: [Vec<f32>; 3] = Default::default();
        for (i, d) in detail.iter_mut().enumerate() {
            smooth(&now, &mut soft, &mut tmp, w, 1 << i);
            *d = now[mine.clone()].iter().zip(&soft[mine.clone()]).map(|(a, b)| a - b).collect();
            std::mem::swap(&mut now, &mut soft);
        }
        for (i, a) in add.iter_mut().enumerate() {
            let d = [detail[0][i], detail[1][i], detail[2][i]];
            let mut edge = 1.0;
            if f.edges > 0.0 {
                let k = ((d[1].abs() + d[2].abs()) / 0.05).min(1.0);
                edge = 1.0 - f.edges * (1.0 - k * k * (3.0 - 2.0 * k));
            }
            let mut boost = 0.0;
            for j in 0..3 {
                let unit = noise[0] * LEVEL[j] * COARSE[j];
                *a += keep(d[j], unit * f.noise * 4.0) - d[j];
                // Noise must not be sharpened along with the photo.
                boost += keep(d[j], unit * (1.2 + f.noise * 3.0)) * gain[j];
            }
            // Strong edges would get a light and dark outline.
            *a += boost * edge / (1.0 + boost.abs() * 7.0);
        }
    }

    let mut tint: [Vec<f32>; 2] = Default::default();
    if f.color > 0.0 {
        for (k, t) in tint.iter_mut().enumerate() {
            let channel = if k == 0 { 2 } else { 0 };
            let mut now: Vec<f32> = src.iter().zip(&y).map(|(c, y)| float(*c)[channel] - y).collect();
            let mut sum = vec![0.0f32; mine.len()];
            for i in 0..4 {
                smooth(&now, &mut soft, &mut tmp, w, 1 << i);
                let limit = noise[k + 1] * LEVEL[i] * COARSE[i] * f.color * 7.0;
                for ((s, a), b) in sum.iter_mut().zip(&now[mine.clone()]).zip(&soft[mine.clone()]) {
                    *s += keep(a - b, limit);
                }
                std::mem::swap(&mut now, &mut soft);
            }
            sum.iter_mut().zip(&now[mine.clone()]).for_each(|(s, a)| *s += a);
            *t = sum;
        }
    }
    for (i, (o, c)) in out.iter_mut().zip(&src[mine.clone()]).enumerate() {
        let mut c = float(*c);
        if f.color > 0.0 {
            let l = y[mine.start + i];
            let (b, r) = (l + tint[0][i], l + tint[1][i]);
            c = [r, (l - r * 0.2627 - b * 0.0593) / 0.678, b];
        }
        let [r, g, b] = c.map(|v| ((v + add[i]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        *o = Color32::from_rgb(r, g, b);
    }
}

// ---------------------------------------------------------------- grain

/// Grain that belongs to the place in the photo, so it does not move when zooming or cropping.
pub struct Grain {
    cells: [f32; 2],
    power: f32,
}

impl Grain {
    /// `plain` is the size of the photo as stored, `step` the distance of two neighboring pixels in it (0 to 1).
    pub fn new(f: &Fine, size: [usize; 2], step: [f32; 2]) -> Option<Self> {
        if f.grain == 0.0 {
            return None;
        }
        let [w, h] = size.map(|n| n as f32);
        let many = 4200.0 / (0.6 + f.size * 2.4);
        let cells = [w / w.max(h) * many, h / w.max(h) * many];
        // Grains smaller than a pixel average out.
        let per = ((step[0] * cells[0]).powi(2) + (step[1] * cells[1]).powi(2)).sqrt();
        Some(Self { cells, power: f.grain * 0.2 / per.max(1.0) })
    }

    #[inline]
    pub fn apply(&self, c: [f32; 3], u: f32, v: f32) -> [f32; 3] {
        let (x, y) = (u.max(0.0) * self.cells[0], v.max(0.0) * self.cells[1]);
        let n = (value(x, y, 1) + value(x * 1.9, y * 1.9, 2) * 0.6) * self.power;
        let l = luma(c).clamp(0.0, 1.0);
        let k = n * (0.3 + 2.8 * l * (1.0 - l));
        c.map(|v| v + k)
    }
}

#[inline]
fn value(x: f32, y: f32, salt: u32) -> f32 {
    let (x0, y0) = (x as u32, y as u32);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |i: u32, j: u32| {
        let mut n = (x0 + i).wrapping_mul(0x9E37_79B1) ^ (y0 + j).wrapping_mul(0x85EB_CA77) ^ salt.wrapping_mul(0xC2B2_AE3D);
        n = (n ^ (n >> 15)).wrapping_mul(0x2C1B_3C6D);
        n = (n ^ (n >> 12)).wrapping_mul(0x297A_2D39);
        ((n ^ (n >> 15)) & 0xFFFF) as f32 / 32768.0 - 1.0
    };
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * fx;
    let low = at(0, 1) + (at(1, 1) - at(0, 1)) * fx;
    top + (low - top) * fy
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gray step from 80 to 170 with noise of the given strength.
    fn photo(w: usize, h: usize, noise: f32) -> Pixels {
        let px = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            let n = |s: u32| (0..4u32).map(|k| value(x as f32 * 7.0, y as f32 * 5.0, s * 10 + k)).sum::<f32>() * noise;
            let base = if x < w / 2 { 80.0 } else { 170.0 };
            let c = [n(1), n(2), n(3)].map(|n| (base + n).clamp(0.0, 255.0) as u8);
            Color32::from_rgb(c[0], c[1], c[2])
        });
        Pixels { size: [w, h], px: px.collect() }
    }

    fn spread(p: &Pixels, f: impl Fn(Color32) -> f32) -> f32 {
        let w = p.size[0];
        let v: Vec<f32> = p.px.iter().enumerate().filter(|(i, _)| (10..w / 2 - 20).contains(&(i % w))).map(|(_, c)| f(*c)).collect();
        let m = v.iter().sum::<f32>() / v.len() as f32;
        (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn noise_goes_and_edges_stay() {
        let p = photo(400, 300, 8.0);
        let q = apply(&p, &Fine { noise: 0.8, color: 0.8, ..Fine::default() }, 1.0).unwrap();
        let light = |c| luma(float(c));
        let tint = |c: Color32| c.r() as f32 - c.b() as f32;
        assert!(spread(&q, light) < spread(&p, light) * 0.4, "{} {}", spread(&q, light), spread(&p, light));
        assert!(spread(&q, tint) < spread(&p, tint) * 0.4);
        let step = |p: &Pixels| (0..300).map(|y| light(p.px[y * 400 + 204]) - light(p.px[y * 400 + 195])).sum::<f32>() / 300.0;
        assert!(step(&q) > step(&p) * 0.9);
    }

    #[test]
    fn sharpening_lifts_edges_only() {
        let mut p = photo(400, 300, 0.0);
        // A soft edge to sharpen.
        for y in 0..300 {
            for x in 0..400 {
                let k = ((x as f32 - 196.0) / 8.0).clamp(0.0, 1.0);
                p.px[y * 400 + x] = Color32::from_gray((80.0 + 90.0 * k * k * (3.0 - 2.0 * k)) as u8);
            }
        }
        let q = apply(&p, &Fine { sharp: 1.0, ..Fine::default() }, 1.0).unwrap();
        assert_eq!(q.px[150 * 400 + 50], p.px[150 * 400 + 50]);
        let swing = |p: &Pixels| p.px[150 * 400 + 202].r() as i32 - p.px[150 * 400 + 198].r() as i32;
        assert!(swing(&q) > swing(&p), "{} {}", swing(&q), swing(&p));
    }

    #[test]
    fn strips_leave_no_seams() {
        let p = photo(64, 500, 6.0);
        let f = Fine { sharp: 0.6, noise: 0.5, color: 0.5, ..Fine::default() };
        let all = apply(&p, &f, 1.0).unwrap();
        let mut one = vec![Color32::BLACK; p.px.len()];
        strip(&p, &f, 1.0, strength(&p), 0, &mut one);
        assert!(all.px == one);
    }

    #[test]
    fn nothing_to_do() {
        let p = photo(100, 100, 5.0);
        assert!(apply(&p, &Fine { grain: 1.0, ..Fine::default() }, 1.0).is_none());
        assert!(apply(&p, &Fine { sharp: 1.0, ..Fine::default() }, 0.1).is_none());
        assert!(apply(&photo(5, 5, 1.0), &Fine { sharp: 1.0, ..Fine::default() }, 1.0).is_none());
        for (w, h) in [(8, 8), (9, 200), (200, 9), (33, 17)] {
            let _ = apply(&photo(w, h, 5.0), &Fine { sharp: 1.0, noise: 1.0, color: 1.0, edges: 1.0, ..Fine::default() }, 1.0);
        }
    }

    /// Measurement: `cargo test --release fine_speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn fine_speed() {
        for (w, h) in [(3456, 2306), (7952, 5304)] {
            let p = photo(w, h, 4.0);
            let t = std::time::Instant::now();
            let _ = apply(&p, &Fine { sharp: 0.5, noise: 0.5, color: 0.5, ..Fine::default() }, 1.0);
            println!("{w} × {h}: {:.0?}", t.elapsed());
        }
    }

    /// To look at: `PHOTO=<file> OUT=<folder> AT=0.5,0.5 cargo test --release fine_looks -- --ignored`.
    #[test]
    #[ignore]
    fn fine_looks() {
        let from = std::path::PathBuf::from(std::env::var_os("PHOTO").unwrap());
        let out = std::path::PathBuf::from(std::env::var_os("OUT").unwrap());
        let i = crate::scan::make_item(from.clone(), 1, 1, 1, 1, false).unwrap();
        let p = crate::decode::full_p3(&i).unwrap();
        let at: Vec<f32> = std::env::var("AT").unwrap_or("0.5,0.5".into()).split(',').map(|v| v.parse().unwrap()).collect();
        println!("noise {:?}", strength(&p).map(|v| v * 255.0));
        let cut = |q: &Pixels, name: &str| {
            let (w, h) = (520, 420);
            let (x, y) = (((q.size[0] - w) as f32 * at[0]) as usize, ((q.size[1] - h) as f32 * at[1]) as usize);
            let px = (y..y + h).flat_map(|y| q.px[y * q.size[0] + x..][..w].to_vec()).collect();
            assert!(crate::mac::save_edited(&Pixels { size: [w, h], px }, &from, &out.join(format!("{name}.jpg"))));
        };
        cut(&p, "0");
        for (n, f) in [
            ("1-sharp", Fine { sharp: 0.4, ..Fine::default() }),
            ("2-sharp-most", Fine { sharp: 1.0, ..Fine::default() }),
            ("3-noise", Fine { noise: 0.4, color: 0.4, ..Fine::default() }),
            ("4-noise-most", Fine { noise: 1.0, color: 1.0, ..Fine::default() }),
            ("5-both", Fine { sharp: 0.5, noise: 0.4, color: 0.4, ..Fine::default() }),
        ] {
            cut(&apply(&p, &f, 1.0).unwrap(), n);
        }
    }
}
