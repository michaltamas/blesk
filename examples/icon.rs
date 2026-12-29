//! Draws the app icon: a lightning bolt of colored facets on a white base.
//! Run: `cargo run --example icon` (the result is in target/Blesk.iconset)

use image::{Rgba, RgbaImage, imageops};

const N: u32 = 1024;
const CELL: f32 = 118.0;

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Distance from a polygon, negative inside.
fn polygon(p: [f32; 2], v: &[[f32; 2]]) -> f32 {
    let (mut d, mut inside) = (f32::MAX, false);
    for i in 0..v.len() {
        let (a, b) = (v[i], v[(i + 1) % v.len()]);
        let (e, w) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let t = ((w[0] * e[0] + w[1] * e[1]) / (e[0] * e[0] + e[1] * e[1])).clamp(0.0, 1.0);
        d = d.min((w[0] - e[0] * t).hypot(w[1] - e[1] * t));
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + e[0] * (p[1] - a[1]) / e[1] {
            inside = !inside;
        }
    }
    if inside { -d } else { d }
}

/// Always the same "random" number 0 to 1.
fn noise(a: i32, b: i32, k: u32) -> f32 {
    let mut h = (a as u32).wrapping_mul(0x9E37_79B1)
        ^ (b as u32).wrapping_mul(0x85EB_CA77)
        ^ k.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) & 0xFFFF) as f32 / 65535.0
}

/// Corner of an irregular net of triangles.
fn knot(i: i32, j: i32) -> [f32; 2] {
    let push = |k| (noise(i, j, k) - 0.5) * CELL * 0.62;
    [i as f32 * CELL + push(1), j as f32 * CELL + push(2)]
}

/// Color of the facet the point lies on.
fn facet(p: [f32; 2]) -> [f32; 3] {
    let (ci, cj) = ((p[0] / CELL).floor() as i32, (p[1] / CELL).floor() as i32);
    for j in cj - 1..=cj + 1 {
        for i in ci - 1..=ci + 1 {
            let [a, b, c, d] = [knot(i, j), knot(i + 1, j), knot(i, j + 1), knot(i + 1, j + 1)];
            for (k, t) in [[a, b, c], [b, d, c]].into_iter().enumerate() {
                if polygon(p, &t) > 0.0 {
                    continue;
                }
                let m = [(t[0][0] + t[1][0] + t[2][0]) / 3.0, (t[0][1] + t[1][1] + t[2][1]) / 3.0];
                let stops = [
                    [1.00, 0.80, 0.22],
                    [1.00, 0.52, 0.18],
                    [0.93, 0.22, 0.36],
                    [0.58, 0.18, 0.66],
                    [0.20, 0.36, 0.92],
                ];
                let q = ((m[1] - 190.0 + (m[0] - 512.0) * 0.25) / 640.0).clamp(0.0, 0.999) * 4.0;
                let c = mix(stops[q as usize], stops[q as usize + 1], q.fract());
                let light = noise(i, j, 7 + k as u32) - 0.5;
                let to = if light > 0.0 { [1.0; 3] } else { [0.12, 0.05, 0.25] };
                return mix(c, to, light.abs() * 0.62);
            }
        }
    }
    [1.0, 0.5, 0.2]
}

fn main() {
    let bolt = [
        [612.0, 190.0], [318.0, 560.0], [486.0, 560.0], [412.0, 834.0], [706.0, 452.0], [538.0, 452.0],
    ];
    let img = RgbaImage::from_fn(N, N, |x, y| {
        let mut sum = [0.0f32; 4];
        // Nine samples per pixel smooth the edges of the facets.
        for s in 0..9 {
            let p = [x as f32 + (s % 3) as f32 / 3.0 + 0.17, y as f32 + (s / 3) as f32 / 3.0 + 0.17];
            // Rounded square in the size Mac icons have.
            let q = [(p[0] - 512.0).abs() - 227.0, (p[1] - 512.0).abs() - 227.0];
            let edge = q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - 185.0;
            if edge > 0.0 {
                continue;
            }
            let c = if polygon(p, &bolt) <= 16.0 {
                facet(p)
            } else {
                let paper = mix([1.0; 3], [0.93, 0.93, 0.95], (p[1] - 100.0) / 824.0);
                // Soft shadow under the bolt.
                let under = (polygon([p[0], p[1] - 14.0], &bolt) - 16.0).max(0.0);
                mix(paper, [0.45, 0.40, 0.55], (1.0 - under / 34.0).max(0.0).powi(2) * 0.30)
            };
            for k in 0..3 {
                sum[k] += c[k];
            }
            sum[3] += 1.0;
        }
        let n = sum[3].max(1.0);
        let b = |f: f32| (f * 255.0).round() as u8;
        Rgba([b(sum[0] / n), b(sum[1] / n), b(sum[2] / n), b(sum[3] / 9.0)])
    });
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/Blesk.iconset");
    std::fs::create_dir_all(&dir).expect("folder");
    for s in [16, 32, 128, 256, 512] {
        for (k, tail) in [(1, ""), (2, "@2x")] {
            let small = imageops::resize(&img, s * k, s * k, imageops::FilterType::Lanczos3);
            small.save(dir.join(format!("icon_{s}x{s}{tail}.png"))).expect("picture");
        }
    }
}
