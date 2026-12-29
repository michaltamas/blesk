//! Rating photos with 0 to 5 stars.
//!
//! Stars are written next to the photo as Lightroom does and also to a file on this computer, so they
//! are at hand at once. Every change is appended to the end of the file and survives even a crash.

use crate::disk;
use crate::scan::{Item, hash};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Which photos to show by rating.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stars {
    Any,
    AtLeast(u8),
    Exactly(u8),
}

impl Stars {
    pub fn hit(self, n: u8) -> bool {
        match self {
            Self::Any => true,
            Self::AtLeast(m) => n >= m,
            Self::Exactly(m) => n == m,
        }
    }
}

/// Decision made while going through new photos.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Flag {
    #[default]
    None,
    Kept,
    Rejected,
}

#[derive(Default)]
pub struct Ratings {
    /// The key is the photo's fingerprint (name, size, time) and, separately, its path.
    stars: HashMap<u64, u8>,
    file: Option<PathBuf>,
}

fn path_key(i: &Item) -> u64 {
    hash(&[b"cesta", i.path.as_os_str().as_encoded_bytes()])
}

/// This key holds the rating last written next to the photo.
fn written_key(i: &Item) -> u64 {
    hash(&[b"xmp", i.path.as_os_str().as_encoded_bytes()])
}

/// Under this key is the decision to keep (1) or reject (2) the photo. Only the path counts: cameras
/// repeat names and a new photo must not come out rejected.
fn flag_key(p: &Path) -> u64 {
    hash(&[b"flag", p.as_os_str().as_encoded_bytes()])
}

fn line(key: u64, stars: u8) -> String {
    format!("{key:016x} {stars}\n")
}

fn parse(text: &str) -> HashMap<u64, u8> {
    let one = |l: &str| {
        let (k, s) = l.split_once(' ')?;
        // An incomplete last line after an outage is skipped.
        let k = (k.len() == 16).then(|| u64::from_str_radix(k, 16).ok())??;
        Some((k, s.parse().ok().filter(|s| *s <= 5)?))
    };
    text.lines().filter_map(one).collect()
}

impl Ratings {
    /// Without `keep` nothing is read or saved (tests and the check screenshot).
    pub fn load(keep: bool) -> Self {
        let file = keep.then(|| disk::support_dir().map(|d| d.join("ratings.txt"))).flatten();
        let Some(file) = file else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(&file) else {
            return Self { file: Some(file), ..Self::default() };
        };
        let stars = parse(&text);
        // When many changes of the same photos pile up, the file is compacted.
        if text.lines().count() > stars.len() * 2 + 1000 {
            let short: String = stars.iter().map(|(k, s)| line(*k, *s)).collect();
            disk::write_safely(&file, |f| std::fs::write(f, &short).is_ok());
        }
        Self { stars, file: Some(file) }
    }

    pub fn get(&self, i: &Item) -> u8 {
        // The fingerprint holds even after the photo is moved, the path even after it is edited.
        let s = self.stars.get(&i.mark);
        s.or_else(|| self.stars.get(&path_key(i))).copied().unwrap_or(0)
    }

    pub fn flag(&self, p: &Path) -> Flag {
        match self.stars.get(&flag_key(p)) {
            Some(1) => Flag::Kept,
            Some(2) => Flag::Rejected,
            _ => Flag::None,
        }
    }

    /// Returns false if the decision could not be saved.
    pub fn set_flag(&mut self, p: &Path, f: Flag) -> bool {
        self.flag(p) == f || self.put(&[flag_key(p)], f as u8)
    }

    /// Returns false if the rating could not be saved.
    pub fn set(&mut self, i: &Item, stars: u8) -> bool {
        let stars = stars.min(5);
        if self.get(i) == stars {
            return true;
        }
        self.put(&[i.mark, path_key(i)], stars)
    }

    /// Stars read from the settings next to the photo. Returns true when that changed the rating.
    pub fn learn(&mut self, i: &Item, stars: u8) -> bool {
        let last = self.stars.get(&written_key(i)).copied();
        // What has not changed since the last write does not overwrite a newer rating from Blesk. Zero on a
        // photo Blesk has not written yet only means that nobody rated it there.
        if last == Some(stars) || (stars == 0 && last.is_none()) {
            return false;
        }
        let new = self.get(i) != stars;
        self.put(&[i.mark, path_key(i), written_key(i)], stars);
        new
    }

    /// The rating is written next to the photo.
    pub fn written(&mut self, i: &Item, stars: u8) {
        self.put(&[i.mark, path_key(i), written_key(i)], stars);
    }

    fn put(&mut self, keys: &[u64], stars: u8) -> bool {
        self.stars.extend(keys.iter().map(|k| (*k, stars)));
        let Some(f) = &self.file else { return true };
        let text: String = keys.iter().map(|k| line(*k, stars)).collect();
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(f)
            .is_ok_and(|mut f| f.write_all(text.as_bytes()).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::make_item;

    #[test]
    fn rating_follows_the_photo() {
        let a = make_item("/a/x.arw".into(), 5, 1, 2, 3, false).unwrap();
        let moved = make_item("/b/x.arw".into(), 5, 9, 2, 9, true).unwrap();
        let edited = make_item("/a/x.arw".into(), 6, 1, 7, 3, false).unwrap();
        let other = make_item("/b/x.arw".into(), 7, 1, 2, 3, false).unwrap();
        let mut r = Ratings::default();
        r.set(&a, 4);
        assert_eq!([&a, &moved, &edited, &other].map(|i| r.get(i)), [4, 4, 4, 0]);
        r.set(&a, 0);
        assert_eq!(r.get(&moved), 0);
    }

    #[test]
    fn lightroom_and_local_stars() {
        let i = make_item("/a/x.arw".into(), 5, 1, 2, 3, false).unwrap();
        let mut r = Ratings::default();
        r.set(&i, 3);
        assert!(!r.learn(&i, 0) && r.get(&i) == 3, "unrated in the file does not erase stars from Blesk");
        assert!(r.learn(&i, 5) && r.get(&i) == 5);
        r.set(&i, 2);
        assert!(!r.learn(&i, 5) && r.get(&i) == 2, "a change that is still being written");
        r.written(&i, 2);
        assert!(r.learn(&i, 0) && r.get(&i) == 0, "cleared in Lightroom");
    }

    #[test]
    fn ratings_survive_restart() {
        let file = std::env::temp_dir().join(format!("blesk-stars-{}", std::process::id()));
        let i = make_item("/a/x.arw".into(), 5, 1, 2, 3, false).unwrap();
        let mut r = Ratings { file: Some(file.clone()), ..Ratings::default() };
        assert!(r.set(&i, 2) && r.set(&i, 5));
        let again = Ratings { stars: parse(&std::fs::read_to_string(&file).unwrap()), file: None };
        std::fs::remove_file(&file).unwrap();
        assert_eq!(again.get(&i), 5);
        // An unwritable location must be reported.
        let mut bad = Ratings { file: Some("/not/there".into()), ..Ratings::default() };
        assert!(!bad.set(&i, 1));
    }

    #[test]
    fn last_line_wins() {
        let p = parse("00000000000000aa 3\n00000000000000aa 5\njunk\n00000000000000bb 9\n00000000000000c");
        assert_eq!(p, HashMap::from([(0xaa, 5)]));
    }

    #[test]
    fn filter() {
        let pass = |s: Stars| (0..=5).filter(|n| s.hit(*n)).collect::<Vec<_>>();
        assert_eq!(pass(Stars::AtLeast(3)), [3, 4, 5]);
        assert_eq!(pass(Stars::Exactly(4)), [4]);
        assert_eq!(pass(Stars::Exactly(0)), [0]);
        assert_eq!(pass(Stars::Any).len(), 6);
    }
}
