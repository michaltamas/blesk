//! Similar shots: bursts and repeated attempts at the same picture. Photos are compared by a tiny gray
//! version made from the thumbnail and by the time between them, so it costs almost nothing.

use crate::mac::Pixels;
use crate::scan::{Item, natural};
use std::collections::{HashMap, HashSet};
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
pub fn seconds(taken: &str) -> Option<i64> {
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

/// A face in the photo: its middle and width as parts of the longer side, and how open the wider eye is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub at: [f32; 2],
    pub wide: f32,
    pub open: f32,
}

/// What decides which shot of a group is the best.
#[derive(Clone, Default, Debug)]
pub struct Seen {
    pub sharp: f32,
    /// Sharpness around the eyes; zero when there are none.
    pub eyes: f32,
    pub faces: Vec<Look>,
    /// How well the main faces came out, together; zero when the system can't tell.
    pub quality: f32,
}

/// Below this the eyes are closed or look down.
const CLOSED: f32 = 0.1;

pub fn see(px: &Pixels) -> Seen {
    let faces = faces(px);
    let [w, h] = px.size;
    // The largest face is what the photo is about, others only when they are nearly as large.
    let top = faces.iter().map(|f| f.0.wide).fold(0.0, f32::max);
    let near = |f: &&(Look, Vec<[f32; 4]>)| f.0.wide > top * 0.6;
    let eyes: Vec<f32> = faces
        .iter()
        .filter(near)
        .flat_map(|f| &f.1)
        .map(|e| {
            let (dx, dy) = ((e[2] - e[0]) * 0.3, (e[3] - e[1]) * 0.8 + 0.002);
            let cut = |v: f32, n: usize| (v.clamp(0.0, 1.0) * n as f32) as usize;
            edges(px, [cut(e[0] - dx, w), cut(e[1] - dy, h), cut(e[2] + dx, w), cut(e[3] + dy, h)])
        })
        .collect();
    Seen {
        sharp: sharpness(px),
        eyes: if eyes.is_empty() { 0.0 } else { eyes.iter().sum::<f32>() / eyes.len() as f32 },
        // The system looks for faces once more, so it is asked only when there are some.
        quality: if faces.is_empty() { 0.0 } else { quality(px, top) },
        faces: faces.into_iter().map(|f| f.0).collect(),
    }
}

/// The sum for the main faces: a shot where somebody turned away must not win by having fewer of them.
fn quality(px: &Pixels, top: f32) -> f32 {
    let k = px.size[0] as f32 / px.size[0].max(px.size[1]) as f32;
    let all = crate::mac::face_quality(px).unwrap_or_default();
    all.iter().filter(|(a, _)| (a[2] - a[0]) * k > top * 0.6).map(|f| f.1).sum()
}

/// Faces large enough to tell something about their eyes, and boxes of the eyes.
fn faces(px: &Pixels) -> Vec<(Look, Vec<[f32; 4]>)> {
    let [w, h] = px.size.map(|n| n as f32);
    let long = w.max(h);
    crate::mac::faces(px)
        .unwrap_or_default()
        .into_iter()
        .filter(|f| f.sure > 0.5 && !f.eyes.is_empty())
        .map(|f| {
            let a = f.area;
            let at = [(a[0] + a[2]) * 0.5 * w / long, (a[1] + a[3]) * 0.5 * h / long];
            let open = f.eyes.iter().map(|e| e.1).fold(0.0, f32::max);
            (Look { at, wide: (a[2] - a[0]) * w / long, open }, f.eyes.iter().map(|e| e.0).collect())
        })
        .filter(|(f, _)| f.wide >= 0.042 && f.wide * long >= 60.0)
        .collect()
}

/// Mean strength of edges in a part of the picture.
fn edges(px: &Pixels, [x0, y0, x1, y1]: [usize; 4]) -> f32 {
    let [w, h] = px.size;
    let y = |i: usize| px.px[i].g() as f32;
    let (mut sum, mut n) = (0.0f32, 0u32);
    for r in y0.max(1)..y1.min(h - 1) {
        for c in x0.max(1)..x1.min(w - 1) {
            let i = r * w + c;
            sum += (4.0 * y(i) - y(i - 1) - y(i + 1) - y(i - w) - y(i + w)).abs();
            n += 1;
        }
    }
    sum / n.max(1) as f32
}

/// Shots of one group where someone has closed eyes that are open in another shot. Some people have narrow eyes
/// or squint when they laugh; without a better shot of the same face nothing is said.
pub fn closed(group: &[(u64, &Seen)]) -> HashSet<u64> {
    let same = |a: &Look, b: &Look| {
        let k = a.wide / b.wide;
        (0.6..1.7).contains(&k) && (a.at[0] - b.at[0]).hypot(a.at[1] - b.at[1]) < a.wide.max(b.wide) * 1.3
    };
    let shut = |id: u64, f: &Look| {
        f.open < CLOSED
            && group.iter().filter(|g| g.0 != id).any(|g| g.1.faces.iter().any(|o| same(f, o) && o.open > (f.open * 1.8).max(0.14)))
    };
    group.iter().filter(|g| g.1.faces.iter().any(|f| shut(g.0, f))).map(|g| g.0).collect()
}

/// The clearly best shot: open eyes go first, then how well the faces came out, then sharpness, on the eyes when
/// every shot has them.
/// Also says whether faces took part in it.
pub fn best(group: &[(u64, &Seen)]) -> Option<(u64, bool)> {
    let shut = closed(group);
    let open: Vec<_> = group.iter().filter(|g| !shut.contains(&g.0)).collect();
    let eyes = !open.is_empty() && open.iter().all(|g| g.1.eyes > 0.0);
    match open[..] {
        // All the others have closed eyes.
        [one] if group.len() > 1 => Some((one.0, true)),
        _ if eyes && open.iter().all(|g| g.1.quality > 0.0) => {
            // A blurred face is no good however nicely it smiles; faces that came out alike are told apart by sharpness.
            let most = open.iter().map(|g| g.1.eyes).fold(0.0, f32::max);
            let clear: Vec<_> = open.iter().filter(|g| g.1.eyes >= most * 0.6).collect();
            let top = clear.iter().map(|g| g.1.quality).fold(0.0, f32::max);
            let good: Vec<_> = clear.iter().filter(|g| g.1.quality >= top * 0.9).collect();
            match good[..] {
                [one] => Some((one.0, true)),
                _ => sharpest(good.iter().map(|g| (g.0, g.1.eyes))).map(|id| (id, true)),
            }
        }
        _ => sharpest(open.iter().map(|g| (g.0, if eyes { g.1.eyes } else { g.1.sharp }))).map(|id| (id, eyes || !shut.is_empty())),
    }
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

    #[test]
    fn closed_eyes_need_a_better_shot() {
        let one = |x: f32, open: f32| Look { at: [x, 0.3], wide: 0.1, open };
        let shot = |faces: &[Look], eyes: f32| Seen { sharp: 5.0, eyes, faces: faces.to_vec(), quality: 0.0 };
        let (a, b, c) = (shot(&[one(0.3, 0.05), one(0.7, 0.3)], 9.0), shot(&[one(0.32, 0.25), one(0.7, 0.3)], 6.0), shot(&[one(0.3, 0.24), one(0.71, 0.28)], 7.0));
        let all = [(1, &a), (2, &b), (3, &c)];
        assert_eq!(closed(&all), HashSet::from([1]));
        assert_eq!(best(&all), Some((3, true)));
        assert_eq!(best(&all[..2]), Some((2, true)));
        // Someone with narrow eyes, or a face elsewhere.
        assert!(closed(&[(1, &a), (2, &shot(&[one(0.3, 0.09)], 1.0))]).is_empty());
        assert!(closed(&[(1, &a), (2, &shot(&[one(0.6, 0.3)], 1.0))]).is_empty());
        // Nicer faces win over slightly sharper ones, not over a blurred shot.
        let nice = |eyes: f32, quality: f32| Seen { quality, ..shot(&[one(0.3, 0.25)], eyes) };
        let (x, y, z) = (nice(9.0, 0.35), nice(7.0, 0.6), nice(3.0, 0.8));
        assert_eq!(best(&[(1, &x), (2, &y), (3, &z)]), Some((2, true)));
        assert_eq!(best(&[(1, &nice(9.0, 0.58)), (2, &y)]), Some((1, true)));
        // Without faces it is the plain sharpness.
        let (d, e) = (Seen { sharp: 9.0, ..Seen::default() }, Seen { sharp: 5.0, ..Seen::default() });
        assert_eq!((best(&[(1, &d), (2, &e)]), best(&[(1, &d)]), best(&[])), (Some((1, false)), None, None));
    }

    /// PICS=<folder> cargo test best_of_real -- --ignored --nocapture: takes the photos by five. Only reads.
    #[test]
    #[ignore]
    fn best_of_real_shots() {
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("PICS").unwrap())).unwrap();
        let mut items = l.items;
        items.sort_by(|a, b| natural(&a.fold, &b.fold));
        for g in items.chunks(5) {
            let seen: Vec<_> = g.iter().filter_map(|i| Some((i.id, i.name.clone(), see(&crate::decode::system(i, 3000, None, &|| true)?.px)))).collect();
            let t = std::time::Instant::now();
            let best = best(&seen.iter().map(|s| (s.0, &s.2)).collect::<Vec<_>>());
            seen.iter().for_each(|s| println!("{} faces {} eyes {:.1} quality {:.2}{}", s.1, s.2.faces.len(), s.2.eyes, s.2.quality, if best.is_some_and(|b| b.0 == s.0) { " BEST" } else { "" }));
            println!("{:?}", t.elapsed());
        }
    }

    /// Which shots of real groups get marked; the same variables as below.
    #[test]
    #[ignore]
    fn closed_in_real_groups() {
        let out = std::path::PathBuf::from(std::env::var_os("OUT").unwrap());
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("RAWS").unwrap())).unwrap();
        let some: Vec<_> = l.items.iter().filter(|i| i.kind == crate::decode::Kind::Raw).cloned().collect();
        let shots: Vec<Shot> = crate::kit::spread(&some, |i| {
            let (px, _) = crate::thumbs::make(i, crate::thumbs::Tier::Mini, None, false, &|| true)?;
            Some(Shot { item: i.clone(), taken: crate::decode::meta(i)?.taken, print: Arc::new(Print::new(&px)) })
        }).into_iter().flatten().collect();
        let places = groups(shots);
        let near: Vec<_> = some.iter().filter(|i| places.contains_key(&i.id)).cloned().collect();
        let t = std::time::Instant::now();
        let seen: HashMap<u64, Seen> = crate::kit::spread(&near, |i| Some((i.id, see(&crate::decode::quick(i, 1600, None, &|| true)?.px)))).into_iter().flatten().collect();
        println!("{} of {} photos in {:.1?}", seen.len(), some.len(), t.elapsed());
        let mut by: std::collections::BTreeMap<u32, Vec<&Arc<Item>>> = Default::default();
        near.iter().for_each(|i| by.entry(places[&i.id].group).or_default().push(i));
        for (n, g) in &by {
            let list: Vec<_> = g.iter().filter_map(|i| Some((i.id, seen.get(&i.id)?))).collect();
            let shut = closed(&list);
            if list.iter().all(|x| x.1.faces.is_empty()) { continue; }
            let best = best(&list);
            println!("{n}: {}", g.iter().map(|i| format!("{}{}{}", i.name, if shut.contains(&i.id) { "-CLOSED" } else { "" }, if best.is_some_and(|b| b.0 == i.id) { "-best" } else { "" })).collect::<Vec<_>>().join(" "));
            for i in g.iter().filter(|_| !shut.is_empty()) {
                let d = crate::decode::quick(i, 1600, None, &|| true).unwrap();
                let rgba: Vec<u8> = d.px.px.iter().flat_map(|c| c.to_array()).collect();
                for f in seen[&i.id].faces.iter().filter(|f| f.open < CLOSED && shut.contains(&i.id)) {
                    let [w, h] = d.px.size;
                    let k = w.max(h) as f32;
                    let cut = |v: f32, n: usize| (v * k).clamp(0.0, n as f32) as usize;
                    let (x0, x1) = (cut(f.at[0] - f.wide * 0.6, w), cut(f.at[0] + f.wide * 0.6, w));
                    let (y0, y1) = (cut(f.at[1] - f.wide * 0.6, h), cut(f.at[1] + f.wide * 0.6, h));
                    let rgba: Vec<u8> = (y0..y1).flat_map(|y| d.px.px[y * w + x0..y * w + x1].iter().flat_map(|c| c.to_array())).collect();
                    image::save_buffer(out.join(format!("face-{}-{:.0}.png", i.name, f.open * 100.0)), &rgba, (x1 - x0) as u32, (y1 - y0) as u32, image::ColorType::Rgba8).unwrap();
                }
                let mark = if shut.contains(&i.id) { "closed" } else if best.is_some_and(|b| b.0 == i.id) { "best" } else { "open" };
                image::save_buffer(out.join(format!("g{n:03}-{}-{mark}.png", i.name)), &rgba, d.px.size[0] as u32, d.px.size[1] as u32, image::ColorType::Rgba8).unwrap();
            }
        }
    }

    /// On real photos: `RAWS=<folder> OUT=<folder> cargo test --release eyes_of_real -- --ignored --nocapture`. Only reads.
    #[test]
    #[ignore]
    fn eyes_of_real_photos() {
        let out = std::path::PathBuf::from(std::env::var_os("OUT").unwrap());
        let l = crate::scan::list(std::path::Path::new(&std::env::var_os("RAWS").unwrap())).unwrap();
        let some: Vec<_> = l.items.iter().filter(|i| i.kind == crate::decode::Kind::Image).cloned().collect();
        let t = std::time::Instant::now();
        let made = crate::kit::spread(&some, |i| {
            let d = crate::decode::system(i, 2400, None, &|| true)?;
            let t = std::time::Instant::now();
            let f = crate::mac::faces(&d.px)?;
            let t = t.elapsed().as_millis();
            let mut lines = Vec::new();
            for (n, f) in f.iter().enumerate() {
                let [w, h] = d.px.size.map(|n| n as f32);
                let wide = (f.area[2] - f.area[0]) * w;
                let open: Vec<_> = f.eyes.iter().map(|e| (e.1 * 100.0).round()).collect();
                lines.push(format!("{} {n} width {wide:.0} sure {:.2} open {open:?} {t} ms", i.name, f.sure));
                if wide < 50.0 { continue; }
                let (x0, y0) = ((f.area[0] * w).max(0.0) as usize, (f.area[1] * h).max(0.0) as usize);
                let (x1, y1) = (((f.area[2] * w) as usize).min(d.px.size[0]), ((f.area[3] * h) as usize).min(d.px.size[1]));
                let rgba: Vec<u8> = (y0..y1).flat_map(|y| (x0..x1).flat_map(move |x| [x, y])).collect::<Vec<_>>().as_chunks::<2>().0.iter().flat_map(|[x, y]| d.px.px[y * d.px.size[0] + x].to_array()).collect();
                let least = f.eyes.iter().map(|e| e.1).fold(9.0, f32::min);
                image::save_buffer(out.join(format!("{:03}-{}-{n}.png", (least * 100.0) as u32, i.name)), &rgba, (x1 - x0) as u32, (y1 - y0) as u32, image::ColorType::Rgba8).unwrap();
            }
            Some(lines)
        });
        made.into_iter().flatten().flatten().for_each(|l| println!("{l}"));
        println!("{} photos in {:.0?}", some.len(), t.elapsed());
    }
}
