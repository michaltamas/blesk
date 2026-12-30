//! A suggested crop: finds what the photo is about and puts a frame around it. Whole people stay in the frame.

use crate::mac::{self, Pixels};

/// Left, top, right, bottom in fractions of the photo.
pub type Area = [f32; 4];

/// What the photo is about.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Subject {
    pub people: Vec<Area>,
    pub things: Vec<Area>,
}

/// People smaller than this are passers-by.
const TALL: f32 = 0.18;
/// A crop never takes more than this away, the photo would lose its surroundings and detail.
const LEAST: f32 = 0.6;
/// Cutting off less than this is not worth it.
const MOST: f32 = 0.93;

pub fn subject(px: &Pixels) -> Subject {
    Subject { people: mac::people(px).unwrap_or_default(), things: mac::objects(px).unwrap_or_default() }
}

fn join(a: Area, b: &Area) -> Area {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The frame with sides in the ratio `q` of fractions; `None` when the photo is fine as it is or it is not clear
/// what it is about. With `always` something is suggested even when little would be cut off.
pub fn frame(s: &Subject, q: f32, always: bool) -> Option<Area> {
    let tall = |a: &Area| a[3] - a[1];
    let top = s.people.iter().map(tall).fold(0.0, f32::max);
    let who = top >= TALL;
    let main = s.people.iter().filter(|p| who && tall(p) >= top * 0.5).copied().reduce(|a, b| join(a, &b));
    let mut keep = match main {
        // Some people are not recognized; the thing they touch usually covers the whole group.
        Some(m) => s.things.iter().filter(|t| t[0] < m[2] && t[2] > m[0] && t[1] < m[3] && t[3] > m[1]).fold(m, join),
        None => s.things.iter().copied().reduce(|a, b| join(a, &b))?,
    };
    let (w, h) = (keep[2] - keep[0], keep[3] - keep[1]);
    let mid = [(keep[0] + keep[2]) * 0.5, (keep[1] + keep[3]) * 0.5];
    let pad = if who { [h * 0.12, h * 0.12] } else { [(w * 0.12).max(0.05), (h * 0.12).max(0.05)] };
    for k in 0..2 {
        keep[k] = (keep[k] - pad[k]).max(0.0);
        keep[k + 2] = (keep[k + 2] + pad[k]).min(1.0);
    }
    let whole = if q >= 1.0 { [1.0, 1.0 / q] } else { [q, 1.0] };
    let n = (0..2).map(|k| (keep[k + 2] - keep[k]) / whole[k]).fold(LEAST, f32::max);
    if n > MOST && !always {
        return None;
    }
    let size = whole.map(|v| v * n.min(1.0));
    let from: [f32; 2] = std::array::from_fn(|k| {
        // A smaller subject goes to the nearest third, a larger one to the middle.
        let small = keep[k + 2] - keep[k] < size[k] * 0.55;
        let want = [1.0 / 3.0, 0.5, 2.0 / 3.0].into_iter().filter(|w| small || *w == 0.5).min_by(|a, b| (a - mid[k]).abs().total_cmp(&(b - mid[k]).abs()));
        let at = mid[k] - want.unwrap_or(0.5) * size[k];
        // The subject may not get out of the frame, and the frame out of the photo.
        let (lo, hi) = (keep[k + 2] - size[k], keep[k]);
        (if lo <= hi { at.clamp(lo, hi) } else { mid[k] - size[k] * 0.5 }).clamp(0.0, 1.0 - size[k])
    });
    Some([from[0], from[1], from[0] + size[0], from[1] + size[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(f: Area, a: Area) -> bool {
        f[0] <= a[0] && f[1] <= a[1] && f[2] >= a[2] && f[3] >= a[3]
    }

    #[test]
    fn frame_keeps_the_subject() {
        let person = [0.4, 0.3, 0.55, 0.92];
        let s = Subject { people: vec![person, [0.9, 0.4, 0.92, 0.45]], things: vec![[0.5, 0.35, 0.7, 0.95], [0.0, 0.0, 0.1, 0.1]] };
        let f = frame(&s, 1.0, false).unwrap();
        assert!(holds(f, person) && holds(f, [0.5, 0.35, 0.7, 0.95]), "{f:?}");
        assert!((f[2] - f[0] - (f[3] - f[1])).abs() < 1e-5, "the photo keeps its shape");
        // Whatever the ratio and place, the frame lies in the photo and has the right shape.
        for q in [0.4f32, 1.0, 1.9] {
            for (x, y) in [(0.0, 0.0), (0.35, 0.6), (0.85, 0.8)] {
                let a = [x, y, x + 0.15, y + 0.2];
                let f = frame(&Subject { people: vec![], things: vec![a] }, q, true).unwrap();
                assert!(holds([0.0, 0.0, 1.0001, 1.0001], f) && holds(f, a), "{q} {a:?} {f:?}");
                assert!(((f[2] - f[0]) / (f[3] - f[1]) - q).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn nothing_is_forced() {
        assert_eq!(frame(&Subject::default(), 1.0, true), None);
        let wide = Subject { people: vec![[0.02, 0.05, 0.4, 1.0], [0.6, 0.1, 0.98, 1.0]], things: vec![] };
        assert_eq!(frame(&wide, 1.0, false), None);
        let f = frame(&wide, 0.5, true).unwrap();
        assert!((f[2] - f[0] - 0.5).abs() < 1e-5 && f[1] == 0.0 && f[3] == 1.0);
    }
}
