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

/// How many color labels there are; 0 is a photo without one.
pub const LABELS: usize = 5;

/// What Lightroom writes for red, yellow, green, blue and purple. Bridge and a Lightroom in another language
/// use their own words, those are recognized when reading.
const WORDS: [&[&str]; LABELS] = [
    &["red", "select", "rot", "auswahl", "rouge", "rojo", "rosso", "červená", "červený"],
    &["yellow", "second", "gelb", "zweite wahl", "jaune", "amarillo", "giallo", "žltá", "žlutá"],
    &["green", "approved", "grün", "genehmigt", "vert", "verde", "zelená"],
    &["blue", "review", "blau", "prüfen", "bleu", "azul", "blu", "modrá"],
    &["purple", "to do", "lila", "violett", "später", "violet", "púrpura", "viola", "fialová"],
];

pub fn label_word(n: u8) -> Option<&'static str> {
    ["Red", "Yellow", "Green", "Blue", "Purple"].get(usize::from(n).checked_sub(1)?).copied()
}

/// A label with a word nobody here knows counts as none.
pub fn label_from(word: &str) -> u8 {
    let word = word.trim().to_lowercase();
    WORDS.iter().position(|w| w.contains(&word.as_str())).map_or(0, |n| n as u8 + 1)
}

/// The two things that are written next to the photo and survive its move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Stars,
    Label,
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

fn path_key(m: Mark, i: &Item) -> u64 {
    let word: &[u8] = if m == Mark::Stars { b"cesta" } else { b"label" };
    hash(&[word, i.path.as_os_str().as_encoded_bytes()])
}

/// This key holds what was last written next to the photo.
fn written_key(m: Mark, i: &Item) -> u64 {
    let word: &[u8] = if m == Mark::Stars { b"xmp" } else { b"label-xmp" };
    hash(&[word, i.path.as_os_str().as_encoded_bytes()])
}

fn print_key(m: Mark, i: &Item) -> u64 {
    if m == Mark::Stars { i.mark } else { hash(&[b"label-mark", &i.mark.to_le_bytes()]) }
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
        self.mark(Mark::Stars, i)
    }

    pub fn label(&self, i: &Item) -> u8 {
        self.mark(Mark::Label, i)
    }

    pub fn mark(&self, m: Mark, i: &Item) -> u8 {
        // The fingerprint holds even after the photo is moved, the path even after it is edited.
        let s = self.stars.get(&print_key(m, i));
        s.or_else(|| self.stars.get(&path_key(m, i))).copied().unwrap_or(0)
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
        self.set_mark(Mark::Stars, i, stars)
    }

    pub fn set_mark(&mut self, m: Mark, i: &Item, value: u8) -> bool {
        let value = value.min(5);
        self.mark(m, i) == value || self.put(&[print_key(m, i), path_key(m, i)], value)
    }

    /// What was read from the settings next to the photo. Returns true when that changed something.
    pub fn learn(&mut self, m: Mark, i: &Item, stars: u8) -> bool {
        let last = self.stars.get(&written_key(m, i)).copied();
        // What has not changed since the last write does not overwrite a newer rating from Blesk. Zero on a
        // photo Blesk has not written yet only means that nobody rated it there.
        if last == Some(stars) || (stars == 0 && last.is_none()) {
            return false;
        }
        let new = self.mark(m, i) != stars;
        self.written(m, i, stars);
        new
    }

    /// The rating is written next to the photo.
    pub fn written(&mut self, m: Mark, i: &Item, stars: u8) {
        self.put(&[print_key(m, i), path_key(m, i), written_key(m, i)], stars);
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
        assert!(!r.learn(Mark::Stars, &i, 0) && r.get(&i) == 3, "unrated in the file does not erase stars from Blesk");
        assert!(r.learn(Mark::Stars, &i, 5) && r.get(&i) == 5);
        r.set(&i, 2);
        assert!(!r.learn(Mark::Stars, &i, 5) && r.get(&i) == 2, "a change that is still being written");
        r.written(Mark::Stars, &i, 2);
        assert!(r.learn(Mark::Stars, &i, 0) && r.get(&i) == 0, "cleared in Lightroom");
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
    fn labels_are_words_in_the_file() {
        for n in 1..=5 {
            assert_eq!(label_from(label_word(n).unwrap()), n);
        }
        assert_eq!((label_from(" Gelb "), label_from("Approved"), label_from("Hochzeit"), label_from("")), (2, 3, 0, 0));
        assert!(label_word(0).is_none() && label_word(6).is_none());
        // A label and stars of one photo do not mix.
        let i = make_item("/a/x.arw".into(), 5, 1, 2, 3, false).unwrap();
        let mut r = Ratings::default();
        r.set(&i, 5);
        r.set_mark(Mark::Label, &i, 2);
        assert_eq!((r.get(&i), r.label(&i)), (5, 2));
        assert!(r.learn(Mark::Label, &i, 4) && !r.learn(Mark::Label, &i, 4));
        // Cleared in Lightroom.
        assert!(r.learn(Mark::Label, &i, 0));
        assert_eq!((r.get(&i), r.label(&i)), (5, 0));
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
