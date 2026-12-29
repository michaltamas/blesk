//! Similar shots: bursts and repeated attempts at the same picture. Photos are compared by a tiny gray
//! version made from the thumbnail and by the time between them, so it costs almost nothing.

use crate::mac::Pixels;
use crate::scan::{Item, natural};
use std::collections::HashMap;
use std::sync::Arc;

/// Side of the gray version; the middle is compared with the other photo slightly moved in all directions.
const SIDE: usize = 20;
const MOVE: usize = 2;
const CORE: usize = SIDE - 2 * MOVE;

#[derive(Clone)]
pub struct Print {
    gray: [u8; SIDE * SIDE],
    tall: bool,
}

/// Place in a group of similar shots.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub group: u32,
    pub at: u32,
    pub of: u32,
}

impl Print {
    pub fn new(px: &Pixels) -> Self {
        let [w, h] = px.size;
        let mut gray = [0; SIDE * SIDE];
        let span = |i: usize, n: usize| (i * n / SIDE, ((i + 1) * n / SIDE).max(i * n / SIDE + 1).min(n));
        for (i, g) in gray.iter_mut().enumerate() {
            let ((x0, x1), (y0, y1)) = (span(i % SIDE, w), span(i / SIDE, h));
            let (mut s, mut n) = (0u32, 0u32);
            for row in px.px.chunks_exact(w.max(1)).take(y1).skip(y0) {
                for c in &row[x0.min(w)..x1] {
                    s += (c.r() as u32 * 54 + c.g() as u32 * 183 + c.b() as u32 * 19) >> 8;
                    n += 1;
                }
            }
            *g = (s / n.max(1)) as u8;
        }
        Self { gray, tall: h > w }
    }

    /// From 0 to 1. Brightness and contrast do not matter, they change during a burst too.
    pub fn alike(&self, other: &Print) -> f32 {
        if self.tall != other.tall {
            return 0.0;
        }
        let part = |p: &Print, dx: usize, dy: usize| {
            let mut v = [0.0f32; CORE * CORE];
            for (y, row) in v.chunks_exact_mut(CORE).enumerate() {
                let from = (y + dy) * SIDE + dx;
                row.iter_mut().zip(&p.gray[from..from + CORE]).for_each(|(v, g)| *v = f32::from(*g));
            }
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            v.iter_mut().for_each(|x| *x -= mean);
            let size = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            (v, size, mean)
        };
        let (a, sa, ma) = part(self, MOVE, MOVE);
        let mut best = 0.0f32;
        for dy in 0..=2 * MOVE {
            for dx in 0..=2 * MOVE {
                let (b, sb, mb) = part(other, dx, dy);
                // An even area (sky, a cap on the lens) has no shape, only its brightness can be compared.
                let flat = 2.0 * CORE as f32;
                if sa < flat || sb < flat {
                    return if sa < flat && sb < flat && (ma - mb).abs() < 12.0 { 0.9 } else { 0.0 };
                }
                let s: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
                best = best.max(s / (sa * sb));
            }
        }
        best
    }
}

/// "2024:05:01 12:33:10" as seconds; only differences matter.
fn seconds(taken: &str) -> Option<i64> {
    let n: Vec<i64> = taken.split([':', ' ', '.']).take(6).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [y, m, d, h, min, s] = n[..] else { return None };
    if y < 1980 {
        return None;
    }
    // Days from the civil calendar (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let yoe = y.rem_euclid(400);
    let days = y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(days * 86_400 + h * 3600 + min * 60 + s)
}

/// How much two neighbors must be alike: the longer between them, the more.
fn enough(gap: Option<i64>) -> f32 {
    match gap.map(i64::abs) {
        Some(0..=2) => 0.6,
        Some(3..=30) => 0.8,
        Some(31..=600) => 0.9,
        None => 0.95,
        _ => 0.985,
    }
}

pub struct Shot {
    pub item: Arc<Item>,
    pub taken: Option<String>,
    pub print: Arc<Print>,
}

/// Groups of at least two shots; the key is the id of the photo.
pub fn groups(shots: Vec<Shot>) -> HashMap<u64, Place> {
    let mut all: Vec<(Option<i64>, Shot)> =
        shots.into_iter().map(|s| (s.taken.as_deref().and_then(seconds), s)).collect();
    all.sort_by(|a, b| {
        let by_name = || natural(&a.1.item.fold, &b.1.item.fold).then_with(|| a.1.item.path.cmp(&b.1.item.path));
        a.0.cmp(&b.0).then_with(by_name)
    });
    let mut out = HashMap::new();
    let mut group = 0;
    let mut close = |g: &mut Vec<&(Option<i64>, Shot)>| {
        if g.len() > 1 {
            for (at, s) in g.iter().enumerate() {
                out.insert(s.1.item.id, Place { group, at: at as u32, of: g.len() as u32 });
            }
            group += 1;
        }
        g.clear();
    };
    let mut now: Vec<&(Option<i64>, Shot)> = Vec::new();
    for s in &all {
        let joins = now.last().zip(now.first()).is_some_and(|(last, first)| {
            let need = enough(last.0.zip(s.0).map(|(a, b)| b - a));
            // A slowly turning camera must not chain a whole walk into one group.
            last.1.print.alike(&s.1.print) >= need && (now.len() == 1 || first.1.print.alike(&s.1.print) >= need - 0.3)
        });
        if !joins {
            close(&mut now);
        }
        now.push(s);
    }
    close(&mut now);
    out
}

/// How sharp the sharpest places of the photo are. Meaningful only between shots of the same scene.
pub fn sharpness(px: &Pixels) -> f32 {
    const TILES: usize = 12;
    let [w, h] = px.size;
    if w < 64 || h < 64 {
        return 0.0;
    }
    let y = |i: usize| {
        let c = px.px[i];
        c.r() as f32 * 0.21 + c.g() as f32 * 0.72 + c.b() as f32 * 0.07
    };
    let mut sum = [(0.0f32, 0u32); TILES * TILES];
    for r in (1..h - 1).step_by(2) {
        for c in 1..w - 1 {
            let i = r * w + c;
            let edge = (4.0 * y(i) - y(i - 1) - y(i + 1) - y(i - w) - y(i + w)).abs();
            let s = &mut sum[r * TILES / h * TILES + c * TILES / w];
            *s = (s.0 + edge, s.1 + 1);
        }
    }
    let mut v: Vec<f32> = sum.iter().map(|(s, n)| s / (*n).max(1) as f32).collect();
    v.sort_by(|a, b| b.total_cmp(a));
    let top = v.len() / 12;
    v[..top].iter().sum::<f32>() / top as f32
}

/// The photo that is clearly sharper than all the others.
pub fn sharpest(all: impl Iterator<Item = (u64, f32)>) -> Option<u64> {
    let mut v: Vec<_> = all.collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    let [first, second, ..] = v[..] else { return None };
    (first.1 > second.1 * 1.08).then_some(first.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::make_item;
    use eframe::egui::Color32;

    /// A scene of soft blobs; `seed` chooses the scene and `dx` moves the camera.
    fn scene(seed: usize, dx: f32, light: f32) -> Pixels {
        let (w, h) = (240, 160);
        let px = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32 + dx, (i / w) as f32 / h as f32);
                let mut v = 90.0;
                for k in 0..9 {
                    let n = crate::scan::hash(&[&[seed as u8, k as u8]]);
                    let (cx, cy) = ((n % 1000) as f32 / 1000.0, (n / 1000 % 1000) as f32 / 1000.0);
                    let d = ((x - cx).powi(2) + (y - cy).powi(2)) / 0.012;
                    v += (-d).exp() * if k % 2 == 0 { 120.0 } else { -80.0 };
                }
                Color32::from_gray((v * light).clamp(0.0, 255.0) as u8)
            })
            .collect();
        Pixels { size: [w, h], px }
    }

    #[test]
    fn the_same_scene_is_alike() {
        let p = |s, dx, l| Print::new(&scene(s, dx, l));
        assert!(p(1, 0.0, 1.0).alike(&p(1, 0.0, 1.0)) > 0.999);
        assert!(p(1, 0.0, 1.0).alike(&p(1, 0.07, 0.8)) > 0.93, "{}", p(1, 0.0, 1.0).alike(&p(1, 0.07, 0.8)));
        assert!(p(1, 0.0, 1.0).alike(&p(2, 0.0, 1.0)) < 0.6, "{}", p(1, 0.0, 1.0).alike(&p(2, 0.0, 1.0)));
        let gray = |v| Print::new(&Pixels { size: [30, 20], px: vec![Color32::from_gray(v); 600] });
        assert!(gray(10).alike(&gray(12)) > 0.8 && gray(10).alike(&gray(90)) == 0.0 && gray(10).alike(&p(1, 0.0, 1.0)) == 0.0);
    }

    #[test]
    fn bursts_make_groups() {
        let shot = |n: usize, taken: &str, seed: usize, dx: f32| Shot {
            item: Arc::new(make_item(format!("/a/{n}.arw").into(), 1, 1, 1, 1, false).unwrap()),
            taken: (!taken.is_empty()).then(|| taken.into()),
            print: Arc::new(Print::new(&scene(seed, dx, 1.0))),
        };
        let all = vec![
            shot(3, "2024:05:01 23:59:59", 1, 0.0),
            shot(1, "2024:05:01 10:00:00", 5, 0.0),
            shot(4, "2024:05:02 00:00:00", 1, 0.03),
            shot(5, "2024:05:02 00:00:01", 1, 0.05),
            shot(6, "2024:05:02 00:00:02", 2, 0.0),
            // The same place a day later is another picture.
            shot(7, "2024:05:03 00:00:01", 1, 0.05),
        ];
        let id = |n: usize| all.iter().find(|s| s.item.name == format!("{n}.arw")).unwrap().item.id;
        let ids = [1, 3, 4, 5, 6, 7].map(id);
        let g = groups(all);
        assert_eq!(g.len(), 3);
        assert_eq!([1, 2, 3].map(|i| (g[&ids[i]].at, g[&ids[i]].of)), [(0, 3), (1, 3), (2, 3)]);
        // Copies without a date.
        assert_eq!(groups(vec![shot(1, "", 3, 0.0), shot(2, "", 3, 0.0), shot(3, "", 4, 0.0)]).len(), 2);
    }

    #[test]
    fn time_goes_over_midnight() {
        let s = |t| seconds(t).unwrap();
        assert_eq!(s("2024:03:01 00:00:01") - s("2024:02:29 23:59:59"), 2);
        assert_eq!(s("2025:01:01 00:00:00") - s("2024:12:31 00:00:00"), 86_400);
        assert!(seconds("0000:00:00 00:00:00").is_none() && seconds("junk").is_none());
    }

    #[test]
    fn blur_is_less_sharp() {
        let px: Vec<_> = (0..200 * 200).map(|i| Color32::from_gray(if (i % 200 / 4 + i / 200 / 4) % 2 == 0 { 40 } else { 210 })).collect();
        let sharp = Pixels { size: [200, 200], px };
        let mut soft = sharp.clone();
        for i in 1..soft.px.len() - 1 {
            let v = (0..3).map(|k| sharp.px[i + k - 1].r() as u32).sum::<u32>() / 3;
            soft.px[i] = Color32::from_gray(v as u8);
        }
        let (a, b) = (sharpness(&sharp), sharpness(&soft));
        assert!(a > b * 1.2, "{a} {b}");
        assert_eq!(sharpest([(1, b), (2, a)].into_iter()), Some(2));
        assert_eq!(sharpest([(1, a), (2, a * 1.01)].into_iter()), None);
    }

    /// On real photos: `RAWS=<folder> cargo test --release groups_of_real -- --ignored --nocapture`. Only reads.
    #[test]
    #[ignore]
    fn groups_of_real_photos() {
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("RAWS").unwrap())).unwrap();
        let some: Vec<_> = l.items.iter().filter(|i| i.kind == crate::decode::Kind::Raw).take(400).cloned().collect();
        let t = std::time::Instant::now();
        let shots: Vec<Shot> = std::thread::scope(|s| {
            let parts: Vec<_> = some.chunks(some.len().div_ceil(8)).map(|c| s.spawn(move || {
                c.iter().filter_map(|i| {
                    let (px, _) = crate::thumbs::make(i, crate::thumbs::Tier::Mini, None, false, &|| true)?;
                    Some(Shot { item: i.clone(), taken: crate::decode::meta(i)?.taken, print: Arc::new(Print::new(&px)) })
                }).collect::<Vec<_>>()
            })).collect();
            parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
        });
        println!("{} prints in {:.0?}", shots.len(), t.elapsed());
        let mut shots = shots;
        shots.sort_by(|a, b| natural(&a.item.fold, &b.item.fold));
        for w in shots.windows(2) {
            let gap = w[0].taken.as_deref().and_then(seconds).zip(w[1].taken.as_deref().and_then(seconds)).map(|(a, b)| b - a);
            println!("{} {:?} {:.3}", w[1].item.name, gap, w[0].print.alike(&w[1].print));
        }
        let t = std::time::Instant::now();
        let mut g: Vec<_> = groups(shots).into_values().filter(|p| p.at == 0).map(|p| p.of).collect();
        g.sort();
        println!("groups {g:?} in {:.1?}", t.elapsed());
    }
}
