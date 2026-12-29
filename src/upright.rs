//! Straightens a photo by the lines in it: buildings stop leaning and falling over.

use crate::edit::{Shape, turned, unturned};
use crate::mac::Pixels;

/// A straight line in the photo: two ends in fractions of the unturned photo, and its length in pixels.
struct Line {
    a: [f32; 2],
    b: [f32; 2],
    len: f32,
}

const LONG: usize = 900;

/// Shape with the lines straightened; `None` when the photo has too few of them.
/// The orientation the pixels are turned with is `file`.
pub fn upright(px: &Pixels, file: u16, now: &Shape, size: [f32; 2]) -> Option<Shape> {
    let lines = lines(px, file);
    let shown = now.shown(file);
    let start = Shape { rotate: 0.0, persp_h: 0.0, persp_v: 0.0, scale: 1.0, shift: [0.0; 2], ..*now };
    // On a turned photo what stands upright lies along the rows of the file.
    let across = shown >= 5;
    let with = |turn: f32, lean: f32| {
        let (persp_h, persp_v) = if across { (lean, 0.0) } else { (0.0, lean) };
        Shape { rotate: turn, persp_h, persp_v, ..start }
    };
    // Angle from the vertical and from the horizontal, in degrees, as a person sees the line.
    let angles = |s: &Shape, l: &Line| {
        let to = |p| {
            let [x, y] = turned(shown, s.unwarp(p, size));
            let [w, h] = if across { [size[1], size[0]] } else { size };
            [x * w, y * h]
        };
        let (a, b) = (to(l.a), to(l.b));
        let (dx, dy) = ((b[0] - a[0]).abs(), (b[1] - a[1]).abs());
        let sign = if (b[0] - a[0]) * (b[1] - a[1]) < 0.0 { -1.0 } else { 1.0 };
        let up = dx.atan2(dy).to_degrees() * sign;
        (up, (90.0 - up.abs()) * sign)
    };
    let standing: Vec<&Line> = lines.iter().filter(|l| angles(&start, l).0.abs() < 24.0).collect();
    let lying: Vec<&Line> = lines.iter().filter(|l| angles(&start, l).1.abs() < 8.0).collect();
    let total: f32 = standing.iter().map(|l| l.len).sum();
    if standing.len() < 6 || total < LONG as f32 * 0.8 {
        return None;
    }
    // Lines far from straight belong to something else (a branch, a roof) and must not decide.
    let far = |v: f32, limit: f32| (v / limit).powi(2).min(1.0);
    let bad = |s: &Shape| {
        let a: f32 = standing.iter().map(|l| far(angles(s, l).0, 3.0) * l.len).sum();
        let b: f32 = lying.iter().map(|l| far(angles(s, l).1, 2.0) * l.len).sum();
        a + b * 0.25
    };
    let (mut best, mut mid, mut reach) = (f32::MAX, [0.0f32; 2], [8.0f32, 1.0f32]);
    for _ in 0..4 {
        let around = mid;
        for i in 0..21 * 21 {
            let at = |k: i32, m: f32, r: f32, max: f32| (m + (k - 10) as f32 / 10.0 * r).clamp(-max, max);
            let q = [at(i % 21, around[0], reach[0], 10.0), at(i / 21, around[1], reach[1], 1.0)];
            // Among equally good ones the smaller change wins.
            let b = bad(&with(q[0], q[1])) * (1.0 + q[1].abs() * 0.05 + q[0].abs() * 0.01);
            if b < best {
                (best, mid) = (b, q);
            }
        }
        reach = reach.map(|r| r * 0.22);
    }
    // One leaning stick or trunk must not turn the whole photo: enough of the length has to stand straight
    // afterwards, in more places next to each other. A person rarely tilts the camera by more than a few
    // degrees, so a large turn needs a much better reason.
    let done = with(mid[0], mid[1]);
    let mut parts = [0.0f32; 10];
    for l in standing.iter().filter(|l| angles(&done, l).0.abs() < 1.5) {
        let [x, _] = turned(shown, [(l.a[0] + l.b[0]) * 0.5, (l.a[1] + l.b[1]) * 0.5]);
        parts[((x * 10.0) as usize).min(9)] += l.len;
    }
    let share = parts.iter().sum::<f32>() / total;
    let places = parts.iter().filter(|p| **p > LONG as f32 * 0.06).count();
    if share < if mid[0].abs() > 3.5 { 0.7 } else { 0.25 } || places < 2 {
        return None;
    }
    if best > bad(&start) * 0.92 {
        return Some(start);
    }
    let mut out = with((mid[0] * 10.0).round() / 10.0, (mid[1] * 100.0).round() / 100.0);
    // Enlarges just enough that no empty corners remain.
    let full = |k: f32| Shape { scale: k, ..out }.covers(size);
    let (mut a, mut b) = (1.0, 2.0);
    if !full(a) {
        for _ in 0..14 {
            let m = (a + b) * 0.5;
            if full(m) { b = m } else { a = m }
        }
        out.scale = (b * 100.0).ceil() / 100.0;
    }
    Some(out)
}

/// Straight edges: neighboring points with the same direction of the gradient join into a line.
fn lines(px: &Pixels, file: u16) -> Vec<Line> {
    let [sw, sh] = px.size;
    let k = (sw.max(sh) as f32 / LONG as f32).max(1.0);
    let (w, h) = (((sw as f32 / k) as usize).max(4), ((sh as f32 / k) as usize).max(4));
    let mut g = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (x0, y0) = (x * sw / w, y * sh / h);
            let (x1, y1) = (((x + 1) * sw / w).max(x0 + 1), ((y + 1) * sh / h).max(y0 + 1));
            let (mut s, mut n) = (0u32, 0u32);
            for yy in (y0..y1).step_by(((y1 - y0) / 4).max(1)) {
                for c in px.px[yy * sw + x0..yy * sw + x1].iter().step_by(((x1 - x0) / 4).max(1)) {
                    s += c.r() as u32 + c.g() as u32 * 2 + c.b() as u32;
                    n += 4;
                }
            }
            g.push(s as f32 / n as f32);
        }
    }
    let mut force = vec![(0.0f32, 0.0f32); w * h];
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let (a, b, c, d) = (g[y * w + x], g[y * w + x + 1], g[(y + 1) * w + x], g[(y + 1) * w + x + 1]);
            let (gx, gy) = ((b + d - a - c) * 0.5, (c + d - a - b) * 0.5);
            force[y * w + x] = (gx.hypot(gy), gy.atan2(gx));
        }
    }
    let mut order: Vec<usize> = (0..w * h).filter(|i| force[*i].0 > 6.0).collect();
    order.sort_by(|a, b| force[*b].0.total_cmp(&force[*a].0));
    let mut used = vec![false; w * h];
    let mut out = Vec::new();
    for start in order {
        if used[start] {
            continue;
        }
        let (mut sx, mut sy) = (force[start].1.cos(), force[start].1.sin());
        let mut all = vec![start];
        used[start] = true;
        let mut i = 0;
        while i < all.len() {
            let (x, y) = (all[i] % w, all[i] / w);
            i += 1;
            for yy in y.saturating_sub(1)..(y + 2).min(h) {
                for xx in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = yy * w + xx;
                    let (m, a) = force[j];
                    // Within about eleven degrees of the direction so far.
                    if !used[j] && m > 6.0 && (a.cos() * sx + a.sin() * sy) > 0.98 * sx.hypot(sy) {
                        used[j] = true;
                        all.push(j);
                        (sx, sy) = (sx + a.cos(), sy + a.sin());
                    }
                }
            }
        }
        if all.len() < 30 {
            continue;
        }
        // The axis of the points weighted by how strong the edge is.
        let (mut m, mut cx, mut cy) = (0.0f32, 0.0f32, 0.0f32);
        for i in &all {
            let f = force[*i].0;
            (m, cx, cy) = (m + f, cx + f * (i % w) as f32, cy + f * (i / w) as f32);
        }
        (cx, cy) = (cx / m, cy / m);
        let (mut xx, mut yy, mut xy) = (0.0f32, 0.0f32, 0.0f32);
        for i in &all {
            let (f, dx, dy) = (force[*i].0, (i % w) as f32 - cx, (i / w) as f32 - cy);
            (xx, yy, xy) = (xx + f * dx * dx, yy + f * dy * dy, xy + f * dx * dy);
        }
        let t = 0.5 * (2.0 * xy).atan2(xx - yy);
        let (c, s) = (t.cos(), t.sin());
        let (mut lo, mut hi, mut wide) = (0.0f32, 0.0f32, 0.0f32);
        for i in &all {
            let (dx, dy) = ((i % w) as f32 - cx, (i / w) as f32 - cy);
            let (l, q) = (dx * c + dy * s, dy * c - dx * s);
            (lo, hi, wide) = (lo.min(l), hi.max(l), wide.max(q.abs()));
        }
        let len = hi - lo;
        if len < LONG as f32 * 0.035 || wide * 2.0 > len * 0.2 {
            continue;
        }
        let at = |l: f32| unturned(file, [(cx + l * c + 1.0) / w as f32, (cy + l * s + 1.0) / h as f32]);
        out.push(Line { a: at(lo), b: at(hi), len });
    }
    out.sort_by(|a, b| b.len.total_cmp(&a.len));
    out.truncate(400);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Base, Facts, Look};
    use eframe::egui::Color32;

    /// A facade: a grid of windows.
    fn house(w: usize, h: usize) -> Pixels {
        let px = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            Color32::from_gray(if x % 90 > 45 && y % 110 > 50 { 50 } else { 190 })
        });
        Pixels { size: [w, h], px: px.collect() }
    }

    #[test]
    fn leaning_house_stands_up() {
        for lean in [Shape { persp_v: 0.4, ..Shape::default() }, Shape { rotate: 3.0, persp_v: -0.3, ..Shape::default() }] {
            let skew = Base::new(house(1200, 800), Facts::default()).render(&Look { shape: Shape { scale: 1.4, ..lean }, ..Look::default() });
            let s = upright(&skew, 1, &Shape::default(), [1200.0, 800.0]).unwrap();
            assert!((s.rotate + lean.rotate).abs() < 0.6, "{s:?}");
            assert!(s.persp_v * lean.persp_v < 0.0 && s.persp_v.abs() > 0.15, "{s:?}");
            assert!(s.scale > 1.0 && s.covers([1200.0, 800.0]));
        }
        let s = upright(&house(1200, 800), 1, &Shape::default(), [1200.0, 800.0]).unwrap();
        assert_eq!((s.rotate, s.persp_v, s.scale), (0.0, 0.0, 1.0), "a straight house stays");
        let flat = Pixels { size: [300, 200], px: vec![Color32::GRAY; 60_000] };
        assert!(upright(&flat, 1, &Shape::default(), [300.0, 200.0]).is_none());
    }
}
