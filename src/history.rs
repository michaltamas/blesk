//! Edit history: every saved state of a photo is kept on this Mac, so that a person can return to it later.
//! One small file for each photo in Application Support; nothing is written into the photo.

use crate::disk;
use crate::edit::Look;
use crate::lang::tr;
use crate::scan::hash;
use crate::settings;
use std::path::{Path, PathBuf};

/// More states than this are not kept, the oldest go first.
const MOST: usize = 40;

/// A saved state and when it was saved (unix seconds).
pub struct Past {
    pub at: i64,
    pub look: Look,
}

fn file(photo: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let dir = disk::support_dir()?.join("history");
    Some(dir.join(format!("{:016x}", hash(&[photo.as_os_str().as_bytes()]))))
}

/// States as (time, settings text); each has a header with its time and length.
fn split(all: &str) -> Vec<(i64, &str)> {
    let mut out = Vec::new();
    let mut rest = all;
    while let Some((head, more)) = rest.split_once('\n') {
        let Some((at, len)) = head.split_once(' ').and_then(|(a, l)| Some((a.parse().ok()?, l.parse::<usize>().ok()?))) else { break };
        let Some(text) = more.get(..len) else { break };
        out.push((at, text));
        rest = more[len..].trim_start_matches('\n');
    }
    out
}

/// Records that the photo was saved with the look `now`; the state before the first edit is kept too.
pub fn add(photo: &Path, before: &Look, now: &Look, raw: bool) {
    let Some(f) = file(photo) else { return };
    let old = std::fs::read_to_string(&f).unwrap_or_default();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let text = |l: &Look| settings::pack(l, raw).text();
    let (before, now) = (text(before), text(now));
    let mut all = split(&old);
    // Another program may have edited the photo since the last time. Texts of the same look may differ in ids.
    let same = |a: &str, b: &str| a == b || settings::unpack(a, raw) == settings::unpack(b, raw);
    for t in [before.as_str(), now.as_str()] {
        if all.last().is_none_or(|l| !same(l.1, t)) {
            all.push((at, t));
        }
    }
    let skip = all.len().saturating_sub(MOST);
    let out: String = all[skip..].iter().map(|(at, t)| format!("{at} {}\n{t}\n", t.len())).collect();
    if f.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) {
        disk::write_safely(&f, |t| std::fs::write(t, &out).is_ok());
    }
}

/// Saved states, newest first.
pub fn of(photo: &Path, raw: bool) -> Vec<Past> {
    let Some(all) = file(photo).and_then(|f| std::fs::read_to_string(f).ok()) else { return Vec::new() };
    split(&all).into_iter().rev().filter_map(|(at, t)| Some(Past { at, look: settings::unpack(t, raw)? })).collect()
}

/// The photo has a new name, its history goes with it.
pub fn moved(from: &Path, to: &Path) {
    if let (Some(a), Some(b)) = (file(from), file(to)) {
        let _ = std::fs::rename(a, b);
    }
}

/// What a step changed, in a word or two.
pub fn what(a: &Look, b: &Look) -> &'static str {
    let mut all = Vec::new();
    let mut see = |changed: bool, name: &'static str| {
        if changed {
            all.push(name);
        }
    };
    see(a.exposure != b.exposure, tr("Exposure"));
    see(a.contrast != b.contrast, tr("Contrast"));
    see(a.highlights != b.highlights, tr("Highlights"));
    see(a.shadows != b.shadows, tr("Shadows"));
    see(a.whites != b.whites, tr("Whites"));
    see(a.blacks != b.blacks, tr("Blacks"));
    see((a.white, a.temperature, a.tint) != (b.white, b.temperature, b.tint), tr("White balance"));
    see(a.vibrance != b.vibrance, tr("Vibrance"));
    see(a.saturation != b.saturation, tr("Saturation"));
    see(a.colors != b.colors || a.extra != b.extra, tr("Curves and colors"));
    see((a.clarity, a.texture, a.dehaze) != (b.clarity, b.texture, b.dehaze), tr("Clarity"));
    see(a.vignette != b.vignette, tr("Vignette"));
    see(a.fine != b.fine, tr("Sharpness and noise"));
    see(a.camera != b.camera, tr("Colors from the camera"));
    see(a.film != b.film, tr("Film look"));
    see(a.shape != b.shape, tr("Geometry"));
    see(a.locals != b.locals, tr("Layers"));
    see(a.spots != b.spots, tr("Retouch"));
    match all[..] {
        [one] => one,
        [] => tr("No change"),
        _ if *b == Look::default() => tr("Everything reset"),
        _ => tr("Several settings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_come_back() {
        let photo = PathBuf::from(format!("/nowhere/history-{}.arw", std::process::id()));
        let look = |e: f32| Look { exposure: e, ..Look::default() };
        add(&photo, &look(0.0), &look(0.5), true);
        add(&photo, &look(0.5), &look(1.0), true);
        // The same state saved again is not a new one.
        add(&photo, &look(1.0), &look(1.0), true);
        let got = |p: &Path| of(p, true).iter().map(|p| p.look.exposure).collect::<Vec<_>>();
        assert_eq!(got(&photo), [1.0, 0.5, 0.0]);
        assert!(of(&photo, true)[0].at > 0);
        let new = photo.with_extension("cr2");
        moved(&photo, &new);
        assert!(got(&photo).is_empty() && got(&new).len() == 3);
        for i in 0..50 {
            add(&new, &look(1.0), &look(i as f32 * 0.02), true);
        }
        assert_eq!(got(&new).len(), MOST);
        let _ = std::fs::remove_file(file(&new).unwrap());
    }

    #[test]
    fn steps_have_names() {
        let (a, mut b) = (Look::default(), Look { exposure: 1.0, ..Look::default() });
        assert_eq!(what(&a, &b), tr("Exposure"));
        b.contrast = 0.2;
        assert_eq!((what(&a, &b), what(&b, &a), what(&a, &a)), (tr("Several settings"), tr("Everything reset"), tr("No change")));
    }
}
