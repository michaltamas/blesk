//! Finds the sky: smooth, fairly bright color that reaches the top of the photo. It is grown downwards while
//! the color changes only gradually, then gaps between branches of the same color are added.
//! The idea comes from PixelLoupe (MIT, © 2026 Ted Lee), the code is our own.

use crate::color;
use crate::edit::unturned;
use crate::mac::{self, Pixels};
use crate::mask::Stroke;

const LONG: usize = 640;

/// The sky as a stroke that covers it. `file` is the orientation the pixels are already turned by.
pub fn sky(px: &Pixels, file: u16) -> Option<Stroke> {
    let small = px.shrunk(LONG);
    // The system knows what a sky is, only not where; a pale wall must not become one.
    if mac::sees_sky(&small).is_some_and(|c| c < 0.12) {
        return None;
    }
    let [w, h] = small.size;
    let on = find(&small)?;
    let map: Vec<f32> = on.iter().map(|b| *b as u8 as f32).collect();
    turned_back(color::painted(&map, w, h)?, file)
}

/// Everything that stands out from the background, as a stroke.
pub fn subject(px: &Pixels, file: u16) -> Option<Stroke> {
    let o = mac::object_at(&px.shrunk(1600), None)?;
    let k = (o.size[0].max(o.size[1]) as f32 / LONG as f32).max(1.0);
    let [w, h] = o.size.map(|n| ((n as f32 / k) as usize).max(1));
    let at = |i: usize| o.on[(i / w * o.size[1] / h) * o.size[0] + i % w * o.size[0] / w];
    let map: Vec<f32> = (0..w * h).map(|i| at(i) as u8 as f32).collect();
    turned_back(color::painted(&map, w, h)?, file)
}

fn turned_back(mut s: Stroke, file: u16) -> Option<Stroke> {
    for d in &mut s.dabs {
        [d[0], d[1]] = unturned(file, [d[0], d[1]]).map(|v| (v * 1e6).round() / 1e6);
    }
    Some(s)
}

/// Lightness and two color differences, roughly even for the eye.
fn tone(c: eframe::egui::Color32) -> [f32; 3] {
    let [r, g, b] = [c.r(), c.g(), c.b()].map(f32::from);
    [r * 0.3 + g * 0.59 + b * 0.11, r - g, b - g]
}

fn far(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) * 0.3 + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn find(p: &Pixels) -> Option<Vec<bool>> {
    let [w, h] = p.size;
    if w < 16 || h < 16 {
        return None;
    }
    let t: Vec<[f32; 3]> = p.px.iter().map(|c| tone(*c)).collect();
    // The largest change against the neighbors two points away.
    let rough: Vec<f32> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let at = |x: usize, y: usize| t[y * w + x];
            let (l, r, u, d) = (x.saturating_sub(2), (x + 2).min(w - 1), y.saturating_sub(2), (y + 2).min(h - 1));
            far(at(l, y), at(r, y)).max(far(at(x, u), at(x, d)))
        })
        .collect();
    // Leaves and grass are greener than any sky, and a night sky is not worth guessing.
    let like = |c: [f32; 3]| c[0] > 38.0 && !(c[1] < -7.0 && c[2] < 4.0) && (c[0] > 90.0 || c[2] > 8.0);
    let mut on = vec![false; w * h];
    let mut todo: Vec<usize> = (0..w * 3).filter(|i| like(t[*i]) && rough[*i] < 14.0).collect();
    todo.iter().for_each(|i| on[*i] = true);
    if todo.len() * 8 < w * 3 {
        return None;
    }
    while let Some(i) = todo.pop() {
        let (x, y) = (i % w, i / w);
        for (dx, dy) in [(0, 1), (1, 0), (-1, 0), (0, -1)] {
            let (Some(x), Some(y)) = (x.checked_add_signed(dx), y.checked_add_signed(dy)) else { continue };
            if x >= w || y >= h {
                continue;
            }
            let j = y * w + x;
            // Towards the horizon or at night the color fades slowly into what would not be a sky by itself.
            let fades = rough[j] < 6.0 && far(t[i], t[j]) < 4.0 && t[j][0] > 20.0 && t[j][2] > -8.0;
            if !on[j] && (fades || rough[j] < 14.0 && far(t[i], t[j]) < 7.0 && like(t[j])) {
                on[j] = true;
                todo.push(j);
            }
        }
    }
    // An overcast sky is all smooth and was found whole; pale houses under it must not join.
    let n = on.iter().filter(|b| **b).count().max(1) as f32;
    let blue = (0..w * h).filter(|i| on[*i]).map(|i| t[i][2]).sum::<f32>() / n;
    if blue > 18.0 {
        clouds(&t, &rough, &mut on, w, h);
    }
    join_parts(&t, &rough, &mut on, w, h);
    // The usual color in each row and how much it varies; rows without a sky take it from the ones above.
    let mut rows: Vec<Option<([f32; 3], f32)>> = vec![None; h];
    for y in 0..h {
        let near = y.saturating_sub(10) * w..(y + 11).min(h) * w;
        let mine: Vec<[f32; 3]> = near.filter(|i| on[*i]).map(|i| t[i]).collect();
        if mine.len() > w / 6 {
            let n = mine.len() as f32;
            let m = mine.iter().fold([0.0; 3], |a, c| std::array::from_fn(|k| a[k] + c[k] / n));
            let s = (mine.iter().map(|c| far(*c, m).powi(2)).sum::<f32>() / n).sqrt();
            rows[y] = Some((m, (s * 2.2 + 5.0).clamp(8.0, 26.0)));
        } else if y > 0 {
            rows[y] = rows[y - 1];
        }
    }
    // How deep the sky goes around each column: gaps are looked for only above that.
    let deep: Vec<usize> = (0..w).map(|x| (0..h).rev().find(|y| on[y * w + x]).unwrap_or(0)).collect();
    let wide = w / 10;
    let first = on.clone();
    for x in 0..w {
        let to = deep[x.saturating_sub(wide)..(x + wide + 1).min(w)].iter().max().copied().unwrap_or(0);
        for y in 0..(to + h / 60).min(h) {
            let i = y * w + x;
            on[i] |= rows[y].is_some_and(|(m, s)| far(t[i], m) < s) && like(t[i]);
        }
    }
    // Lonely points outside the first find are leaves with a reflection, not gaps.
    let sum = |v: &[bool], i: usize| {
        let (x, y) = (i % w, i / w);
        (y.saturating_sub(1)..(y + 2).min(h)).map(|y| v[y * w + x.saturating_sub(1)..y * w + (x + 2).min(w)].iter().filter(|b| **b).count()).sum::<usize>()
    };
    let out: Vec<bool> = (0..w * h).map(|i| if on[i] { first[i] || sum(&on, i) >= 4 } else { sum(&on, i) >= 7 }).collect();
    let mut out = out;
    close_gaps(&t, &mut out, w, h);
    (out.iter().filter(|b| **b).count() * 40 > w * h).then_some(out)
}

/// Smooth parts behind the edge of a cloud join when the sky is around most of them and the color is similar.
fn join_parts(t: &[[f32; 3]], rough: &[f32], on: &mut [bool], w: usize, h: usize) {
    const DIRS: [(isize, isize); 4] = [(0, 1), (1, 0), (-1, 0), (0, -1)];
    let step = |i: usize, (dx, dy): (isize, isize), far: isize| {
        let (x, y) = ((i % w).checked_add_signed(dx * far)?, (i / w).checked_add_signed(dy * far)?);
        (x < w && y < h).then_some(y * w + x)
    };
    let n = on.iter().filter(|b| **b).count().max(1) as f32;
    let sky = (0..w * h).filter(|i| on[*i]).fold([0.0; 3], |a, i| std::array::from_fn(|k| a[k] + t[i][k] / n));
    for _ in 0..2 {
        let mut seen = on.to_vec();
        for start in 0..w * h {
            let fits = |i: usize| rough[i] < 14.0 && t[i][0] > 80.0 && far(t[i], sky) < 45.0;
            if seen[start] || !fits(start) {
                continue;
            }
            let (mut all, mut k) = (vec![start], 0);
            let (mut open, mut other) = (0usize, 0usize);
            seen[start] = true;
            while k < all.len() {
                let i = all[k];
                k += 1;
                for d in DIRS {
                    let Some(j) = step(i, d, 1) else { continue };
                    if seen[j] && !on[j] {
                        continue;
                    }
                    if !on[j] && fits(j) {
                        seen[j] = true;
                        all.push(j);
                    } else if (1..9).any(|f| step(i, d, f).is_some_and(|j| on[j])) {
                        open += 1;
                    } else {
                        other += 1;
                    }
                }
            }
            if all.len() > 40 && open > other {
                all.into_iter().for_each(|i| on[i] = true);
            }
        }
    }
}

/// Small bright places with the sky all around are wisps of cloud.
fn close_gaps(t: &[[f32; 3]], on: &mut [bool], w: usize, h: usize) {
    let mut seen = on.to_vec();
    for start in 0..w * h {
        if seen[start] {
            continue;
        }
        let (mut all, mut n, mut edge, mut light) = (vec![start], 0, false, 0.0);
        seen[start] = true;
        while n < all.len() {
            let (x, y) = (all[n] % w, all[n] / w);
            light += t[all[n]][0];
            n += 1;
            edge |= y + 1 == h;
            for (dx, dy) in [(0, 1), (1, 0), (-1, 0), (0, -1)] {
                let (Some(x), Some(y)) = (x.checked_add_signed(dx), y.checked_add_signed(dy)) else { continue };
                if x < w && y < h && !seen[y * w + x] {
                    seen[y * w + x] = true;
                    all.push(y * w + x);
                }
            }
        }
        if !edge && n * 300 < w * h && light / n as f32 > 100.0 {
            all.into_iter().for_each(|i| on[i] = true);
        }
    }
}

/// Clouds have edges of their own. Below a blue sky the search goes on down every column through what is
/// bright and gray or blue; roofs, trees and hills stop it.
fn clouds(t: &[[f32; 3]], rough: &[f32], on: &mut [bool], w: usize, h: usize) {
    let cloud = |i: usize| {
        let c = t[i];
        c[0] > 100.0 && (c[2] > 24.0 || (c[1].abs() < 16.0 && c[2] > -9.0)) && rough[i] < 60.0
    };
    let most = h / 60 + 3;
    let reach: Vec<usize> = (0..w)
        .map(|x| {
            let (mut last, mut miss) = (0, 0);
            for y in 0..h {
                if on[y * w + x] || cloud(y * w + x) {
                    (last, miss) = (y + 1, 0);
                } else {
                    miss += 1;
                    if miss > most {
                        break;
                    }
                }
            }
            last
        })
        .collect();
    let side = w / 40 + 2;
    for x in 0..w {
        // One column that slips through between two roofs does not count, nor one that stops at a dark wisp.
        let mut near = reach[x.saturating_sub(side)..(x + side + 1).min(w)].to_vec();
        near.sort_unstable();
        let usual = near[near.len() / 2];
        for y in 0..reach[x].max(usual).min(usual + h / 40) {
            on[y * w + x] |= cloud(y * w + x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    #[test]
    fn sky_over_a_roof() {
        let (w, h) = (600, 400);
        let px = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            // A pole in front of the sky, a gradient and noise.
            if y > 220 || (x > 300 && x < 312 && y > 40) {
                Color32::from_rgb(90 + (x * 7 % 40) as u8, 60, 40)
            } else {
                Color32::from_rgb(90 + (y / 4) as u8, 140 + (y / 5) as u8, 215 + (x * y % 5) as u8)
            }
        });
        let on = find(&Pixels { size: [w, h], px: px.collect() }).unwrap();
        assert!(on[100 * w + 100] && on[210 * w + 500] && !on[150 * w + 306] && !on[300 * w + 100]);
        let share = on.iter().filter(|b| **b).count() as f32 / on.len() as f32;
        assert!((share - 0.54).abs() < 0.03, "{share}");
        let wall = Pixels { size: [w, h], px: (0..w * h).map(|i| Color32::from_rgb(40, 90 + (i * 31 % 80) as u8, 30)).collect() };
        assert!(find(&wall).is_none());
    }

    /// To look at: `RAWS=<folder> OUT=<folder> cargo test --release sky_looks -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn sky_looks() {
        let dir = std::env::var_os("RAWS").unwrap();
        let out = std::path::PathBuf::from(std::env::var_os("OUT").unwrap());
        for i in crate::scan::list(std::path::Path::new(&dir)).unwrap().items {
            let Some(d) = crate::decode::system(&i, 1600, None, &|| true) else { continue };
            let t = std::time::Instant::now();
            let made = [("sky", sky(&d.px, d.turn)), ("back", subject(&d.px, d.turn))];
            let c = mac::sees_sky(&d.px.shrunk(LONG));
            println!("{}: sky {c:?} {:?}, subject {:?}, {:.0?}", i.name, made[0].1.as_ref().map(|s| s.dabs.len()), made[1].1.as_ref().map(|s| s.dabs.len()), t.elapsed());
            let b = crate::edit::Base::new(d.px, crate::edit::Facts { orientation: d.turn, ..Default::default() });
            for (name, s) in made {
                let Some(s) = s else { continue };
                let mut l = crate::mask::Local::new("x".into(), crate::mask::Area::Brush(std::sync::Arc::new(vec![s])));
                l.parts[0].inverted = name == "back";
                let q = b.render_with(&crate::edit::Look::default(), Some(&crate::edit::Show::Mask(l)));
                assert!(mac::save_edited(&q.shrunk(700), &i.path, &out.join(format!("{name}-{}.jpg", i.name))));
            }
        }
    }
}
