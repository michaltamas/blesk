//! Selection by clicks: the system finds what lies under a click and every other click adds to it or takes away.
//! macOS 27 offers it only to Swift, so the helper does it. It runs from the first click until the photo is closed.

use crate::helper::Talk;
use crate::mac::{Object, Pixels};
use std::path::Path;
use std::sync::Mutex;

const SIDE: usize = 2048;

/// A place in fractions of the photo and whether it belongs to the selection.
pub type Click = ([f32; 2], bool);

pub enum Answer {
    Found(Object),
    Nothing,
    /// The system is only now downloading what it needs for it.
    Later,
}

/// After an update the system prepares the model anew and fails when two helpers ask for it at once.
static ONE: Mutex<()> = Mutex::new(());

pub struct Selector {
    talk: Talk,
    size: [usize; 2],
}

impl Selector {
    /// `None` on older systems.
    pub fn start(px: &Pixels) -> Option<Self> {
        Self::with(crate::people::helper()?, px)
    }

    fn with(helper: &Path, px: &Pixels) -> Option<Self> {
        let small;
        let px = if px.size[0].max(px.size[1]) > SIDE {
            small = px.shrunk(SIDE);
            &small
        } else {
            px
        };
        let mut talk = Talk::start(helper, "select")?;
        (talk.show(px)? == "P").then_some(Self { talk, size: px.size })
    }

    /// `None` when the helper does not work; it is not to be asked again.
    /// What was added by a click stays selected even after a click that should take it away, so the click that
    /// added it is forgotten then.
    pub fn find(&mut self, clicks: &mut Vec<Click>) -> Option<Answer> {
        loop {
            let answer = self.find_once(clicks)?;
            let (Answer::Found(o), Some(&(p, false))) = (&answer, clicks.last()) else { return Some(answer) };
            let at: [usize; 2] = std::array::from_fn(|k| ((p[k] * o.size[k] as f32) as usize).min(o.size[k] - 1));
            let far = |c: &Click| (c.0[0] - p[0]).hypot(c.0[1] - p[1]);
            let added = (0..clicks.len()).filter(|i| clicks[*i].1);
            let near = added.clone().min_by(|a, b| far(&clicks[*a]).total_cmp(&far(&clicks[*b])));
            match near.filter(|_| o.on[at[1] * o.size[0] + at[0]] && added.count() > 1) {
                Some(i) => drop(clicks.remove(i)),
                None => return Some(answer),
            }
            // The first one has to be one that adds.
            clicks.sort_by_key(|c| !c.1);
        }
    }

    fn find_once(&mut self, clicks: &[Click]) -> Option<Answer> {
        let all: String = clicks.iter().map(|(p, on)| format!("\t{} {} {}", p[0], p[1], u8::from(*on))).collect();
        let _one = ONE.lock();
        match self.talk.ask(&format!("S{all}"))?.as_str() {
            "W" => Some(Answer::Later),
            "N" => Some(Answer::Nothing),
            "M" => {
                let raw = std::fs::read(&self.talk.file).ok()?;
                let _ = std::fs::remove_file(&self.talk.file);
                (raw.len() == self.size[0] * self.size[1])
                    .then(|| Answer::Found(Object { size: self.size, on: raw.iter().map(|v| *v > 127).collect() }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    /// BLESK_HELPER=<built helper> cargo test selects_by_clicks -- --ignored --nocapture
    #[test]
    #[ignore]
    fn selects_by_clicks() {
        let helper = std::path::PathBuf::from(std::env::var_os("BLESK_HELPER").unwrap());
        let [w, h] = [900usize, 600];
        let inside = |x: usize, y: usize, c: [f32; 2]| (x as f32 - c[0]).hypot(y as f32 - c[1]) < 90.0;
        let (a, b) = ([220.0, 150.0], [650.0, 420.0]);
        let px = (0..w * h)
            .map(|i| match (i % w, i / w) {
                (x, y) if inside(x, y, a) => Color32::from_rgb(220, 40, 30),
                (x, y) if inside(x, y, b) => Color32::from_rgb(240, 200, 30),
                _ => Color32::from_rgb(60, 90, 120),
            })
            .collect();
        let mut s = Selector::with(&helper, &Pixels { size: [w, h], px }).unwrap();
        let at = |c: [f32; 2]| [c[0] / w as f32, c[1] / h as f32];
        let mut ask = |clicks: &[Click]| {
            let mut clicks = clicks.to_vec();
            let start = std::time::Instant::now();
            let Some(Answer::Found(o)) = s.find(&mut clicks) else { panic!("nothing found") };
            println!("{:?}", start.elapsed());
            let on = |c: [f32; 2]| o.on[c[1] as usize * w + c[0] as usize];
            (on(a), on(b), on([450.0, 300.0]))
        };
        assert_eq!(ask(&[(at(a), true)]), (true, false, false));
        assert_eq!(ask(&[(at(a), true), (at(b), true)]), (true, true, false));
        assert_eq!(ask(&[(at(a), true), (at(b), true), (at(a), false)]), (false, true, false));
        let mask = s.talk.file.clone();
        drop(s);
        assert!(!mask.exists());
    }
}
