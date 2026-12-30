//! What is in the photos: things and written text that macOS recognizes on this Mac. Off until the person
//! turns it on; then every photo is looked at once, slowly in the background, and the result is remembered.

use crate::app::{App, Filter, Indexer, index_calmly};
use crate::decode::{self, Kind};
use crate::lang::{self, Lang};
use crate::scan::{Item, fold};
use crate::{disk, mac, thumbs};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const FILE: &str = "contents.txt";
const LIMIT: u64 = 256 << 20;
/// Longer side of the picture that is looked at; small inscriptions need more than a thumbnail.
const SIDE: u32 = 2048;
/// Written text kept with one photo, a photographed page would otherwise take too much.
const TEXT: usize = 600;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Content {
    things: Vec<&'static str>,
    text: String,
    /// How good the photo looks to the system, from -1 to 1; pictures of papers and screens are at the bottom.
    score: Option<f32>,
}

/// Words for one thing: in English, Slovak, Czech and German, in the order of `Lang::ALL`.
type Words = [Vec<&'static str>; 4];

static WORDS: LazyLock<HashMap<&'static str, Words>> = LazyLock::new(|| {
    let lines = include_str!("lang/things.txt").lines().filter(|l| !l.starts_with('#'));
    lines
        .filter_map(|l| {
            let mut p = l.split('|');
            let name = p.next()?;
            Some((name, std::array::from_fn(|_| p.next().unwrap_or_default().split(',').filter(|w| !w.is_empty()).collect())))
        })
        .collect()
});

/// Every name of a thing met so far. There are about 1300 of them, so they are kept forever.
static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);

fn known(name: &str) -> &'static str {
    let mut all = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    match all.get(name) {
        Some(n) => n,
        None => {
            let n: &'static str = Box::leak(name.to_owned().into_boxed_str());
            all.insert(n);
            n
        }
    }
}

/// Endings by which forms of one word differ ("auto", "autá", "autami").
const ENDINGS: &[&str] = &["", "a", "e", "i", "o", "u", "y", "s", "es", "en", "er", "ov", "om", "ou", "am", "ami", "ach", "och", "ech", "mi", "im"];

/// Is the searched word the same as this one, its beginning, or another form of it? Both without diacritics.
fn alike(word: &str, asked: &str) -> bool {
    if word == asked || (asked.len() > 3 && word.starts_with(asked)) {
        return true;
    }
    let same: usize = word.chars().zip(asked.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    same > 2 && ENDINGS.contains(&&word[same..]) && ENDINGS.contains(&&asked[same..])
}

fn names(thing: &'static str, l: Lang) -> Vec<&'static str> {
    let words = WORDS.get(thing);
    let of = |l: Lang| words.map_or(&[][..], |w| &w[l as usize][..]);
    let mut out = of(l).to_vec();
    if l != Lang::En {
        out.extend(of(Lang::En));
    }
    out
}

/// One searched word and the things it can mean.
pub struct Ask {
    pub word: String,
    things: HashSet<&'static str>,
}

/// Splits the search into words; `things` when the content is searched too.
pub fn asked(search: &str, things: bool) -> Vec<Ask> {
    let all: Vec<&'static str> = match NAMES.lock() {
        Ok(n) if things => n.iter().flatten().copied().collect(),
        _ => Vec::new(),
    };
    let means = |thing: &'static str, word: &str| {
        thing.split('_').any(|w| alike(w, word)) || names(thing, lang::now()).iter().any(|n| fold(n).split(' ').any(|w| alike(w, word)))
    };
    fold(search)
        .split_whitespace()
        .map(|w| Ask { word: w.to_owned(), things: all.iter().copied().filter(|t| w.len() > 1 && means(t, w)).collect() })
        .collect()
}

impl Content {
    pub fn hit(&self, a: &Ask) -> bool {
        self.things.iter().any(|t| a.things.contains(t)) || (a.word.len() > 2 && self.text.contains(&a.word))
    }

    fn line(&self, id: u64) -> String {
        let score = self.score.map_or_else(String::new, |s| format!("{s:.3}"));
        format!("{id:016x}\t{}\t{score}\t{}\n", self.things.join(" "), self.text)
    }

    fn parse(l: &str) -> Option<(u64, Self)> {
        let mut p = l.split('\t');
        let id = u64::from_str_radix(p.next()?, 16).ok()?;
        let things = p.next()?.split(' ').filter(|t| !t.is_empty()).map(known).collect();
        let score = p.next()?.parse().ok();
        // A line cut by a sudden end of the app has no last part.
        Some((id, Self { things, score, text: p.next()?.to_owned() }))
    }

    pub fn see(px: &mac::Pixels) -> Self {
        let things = mac::things(px).unwrap_or_default().iter().map(|t| known(t)).collect();
        let mut text = String::new();
        for t in mac::written(px).unwrap_or_default() {
            for w in fold(&t).split_whitespace() {
                if text.len() + w.len() < TEXT {
                    text.push_str(w);
                    text.push(' ');
                }
            }
        }
        Self { things, text: text.trim_end().to_owned(), score: mac::beauty(px) }
    }
}

/// One photo when choosing the best: its id, when it was taken in seconds, and how good it looks.
pub type Rated = (u64, i64, f32);

/// The best tenth of the photos. A photo taken soon after a chosen one must be clearly better than others,
/// otherwise one nice place would fill the whole choice.
pub fn best(mut all: Vec<Rated>) -> HashSet<u64> {
    const LEAST: usize = 12;
    const MOST: usize = 120;
    let many = (all.len() / 10).clamp(LEAST, MOST);
    let mut out = HashSet::new();
    while out.len() < many {
        let Some((at, _)) = all.iter().enumerate().max_by(|a, b| a.1.2.total_cmp(&b.1.2).then(b.1.0.cmp(&a.1.0))) else { break };
        let (id, when, score) = all.swap_remove(at);
        if score < 0.0 {
            break;
        }
        out.insert(id);
        for (_, t, s) in &mut all {
            *s -= match (*t - when).abs() {
                0..=60 => 0.35,
                61..=600 => 0.12,
                601..=3600 => 0.03,
                _ => 0.0,
            };
        }
    }
    out
}

/// Things that say nothing as a keyword.
const DULL: &[&str] = &[
    "structure", "material", "conveyance", "optical_equipment", "land", "machine", "adult", "container", "liquid", "housewares", "textile",
    "wood_processed", "wood_natural", "water_body", "vehicle", "domicile", "consumer_electronics", "office_supplies", "tool", "tableware", "utensil",
    "headgear", "sports_equipment", "engine_vehicle", "raw_glass", "celestial_body", "chair_other", "road_other", "watercraft", "mammal", "ungulates",
];

/// Keywords for what is in the photo, in the language of the app.
pub fn keywords(c: &Content) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in c.things.iter().filter(|t| !DULL.contains(t)) {
        let words = WORDS.get(t);
        let word = match lang::now() {
            Lang::En => Some(words.and_then(|w| w[0].first()).map_or_else(|| t.replace('_', " "), |w| (*w).to_owned())),
            l => words.and_then(|w| w[l as usize].first()).map(|w| (*w).to_owned()),
        };
        out.extend(word.filter(|w| !out.contains(w)));
    }
    out
}

/// The English word in the language of the app, when it is known.
pub fn translated(word: &str) -> Option<String> {
    let l = lang::now();
    let word = fold(word);
    if l == Lang::En {
        return Some(word);
    }
    let same = |a: &str| fold(a) == word || fold(a).strip_suffix('s') == Some(&word) || word.strip_suffix('s') == Some(&fold(a));
    let by_name = |(n, _): &(&&'static str, &Words)| same(&n.replace('_', " "));
    let found = WORDS.iter().find(by_name).or_else(|| WORDS.iter().find(|(_, w)| w[0].iter().any(|x| same(x))));
    found.and_then(|(_, w)| w[l as usize].first()).map(|w| (*w).to_owned())
}

/// The picture for recognizing. From the network only as much as the thumbnail needs.
pub fn picture(i: &Item) -> Option<mac::Pixels> {
    let made = std::panic::catch_unwind(|| {
        if i.remote {
            thumbs::make(i, thumbs::Tier::Large, disk::cache_dir().as_deref(), false, &|| true).map(|d| d.0)
        } else {
            decode::quick(i, SIDE, None, &|| true).map(|d| d.px)
        }
    });
    made.ok().flatten()
}

fn read(i: &Arc<Item>) -> Option<(u64, Content)> {
    // One that can't be read has nothing to say either.
    Some((i.id, picture(i).map(|p| Content::see(&p)).unwrap_or_default()))
}

fn load() -> HashMap<u64, Content> {
    let Some(f) = disk::cache_dir().map(|d| d.join(FILE)) else { return HashMap::new() };
    if std::fs::metadata(&f).is_ok_and(|m| m.len() > LIMIT) {
        let _ = std::fs::remove_file(&f);
    }
    std::fs::read_to_string(f).map(|t| t.lines().filter_map(Content::parse).collect()).unwrap_or_default()
}

fn save(new: &[(u64, Content)]) {
    let Some(f) = disk::cache_dir().map(|d| d.join(FILE)) else { return };
    let text: String = new.iter().map(|(id, c)| c.line(*id)).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// What the app knows about the content of photos.
#[derive(Default)]
pub struct Contents {
    pub all: HashMap<u64, Content>,
    loading: Option<Receiver<HashMap<u64, Content>>>,
    loaded: bool,
    reader: Option<Indexer<(u64, Content)>>,
    /// Photos of the folder have been gone through already.
    asked: bool,
    left: usize,
    shown: Option<Instant>,
}

impl Contents {
    /// Another folder or other files in it.
    pub fn again(&mut self) {
        (self.reader, self.asked, self.left) = (None, false, 0);
    }

    pub fn score(&self, id: u64) -> Option<f32> {
        self.all.get(&id)?.score
    }

    /// Content is still being found out; the check screenshot waits for it.
    pub fn busy(&self) -> bool {
        self.loading.is_some() || self.reader.is_some() || !self.asked
    }

    pub fn left(&self) -> usize {
        self.left
    }

    /// The file of the photo has changed, its content has not.
    pub fn carry(&mut self, old: u64, new: u64) {
        if let Some(c) = self.all.remove(&old) {
            save(&[(new, c.clone())]);
            self.all.insert(new, c);
        }
    }
}

impl App {
    pub fn show_contents(&mut self, on: bool) {
        self.set.content = on;
        self.contents.again();
        self.refresh();
    }

    pub fn read_contents(&mut self, ctx: &egui::Context) {
        if !self.set.content {
            return;
        }
        let c = &mut self.contents;
        if !c.loaded {
            c.loaded = true;
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(load());
                ctx.request_repaint();
            });
            c.loading = Some(rx);
        }
        let mut news = false;
        if let Some(all) = c.loading.as_ref().and_then(|r| r.try_recv().ok()) {
            (c.all, c.loading) = (all, None);
            news = true;
        }
        if !c.asked && c.loading.is_none() && !self.scanning {
            c.asked = true;
            let behind: HashSet<u64> = self.pairs.values().map(|i| i.id).collect();
            let missing: Vec<_> =
                self.items.iter().filter(|i| i.kind != Kind::Video && !behind.contains(&i.id) && !c.all.contains_key(&i.id)).cloned().collect();
            c.left = missing.len();
            if !missing.is_empty() {
                c.reader = Some(index_calmly(missing, ctx.clone(), read));
            }
        }
        if let Some(r) = &c.reader {
            let (got, ended) = r.take();
            if !got.is_empty() {
                c.left = c.left.saturating_sub(got.len());
                save(&got);
                c.all.extend(got);
                news = true;
            }
            if ended {
                (c.reader, c.left) = (None, 0);
            }
            // Found photos are added while reading, but not so often that the list would not stand still.
            news |= ended;
            if !ended && c.shown.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                news = false;
            }
        }
        if news && (!self.search.trim().is_empty() || self.filter == Filter::Best) && self.viewer.is_none() {
            self.contents.shown = Some(Instant::now());
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_is_whole() {
        let lines: Vec<_> = include_str!("lang/things.txt").lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines.len(), WORDS.len(), "nothing is there twice");
        for l in lines {
            let p: Vec<_> = l.split('|').collect();
            assert!(p.len() == 5 && p[2..].iter().all(|w| !w.is_empty()), "{l}");
        }
    }

    #[test]
    fn best_photos_are_varied() {
        // A burst of twenty nice shots, and other places where the photos are a bit worse.
        let mut all: Vec<Rated> = (0..20).map(|n| (n, n as i64, 0.7)).collect();
        all.extend((20..40).map(|n| (n, n as i64 * 10_000, 0.5)));
        all.extend((40..60).map(|n| (n, n as i64 * 10_000, -0.2)));
        let b = best(all);
        assert_eq!(b.len(), 12);
        assert_eq!(b.iter().filter(|id| **id < 20).count(), 1);
        assert!(b.iter().all(|id| *id < 40), "nothing bad only to have enough");
        assert!(best(Vec::new()).is_empty());
    }

    #[test]
    fn forms_of_words() {
        for (a, b) in [("auto", "auta"), ("vodopad", "vodopady"), ("hory", "hora"), ("cats", "cat"), ("automobil", "auto"), ("more", "mori")] {
            assert!(alike(a, b), "{a} {b}");
        }
        for (a, b) in [("horse", "hora"), ("carnival", "car"), ("cathedral", "cat"), ("les", "leto"), ("most", "mesto")] {
            assert!(!alike(a, b), "{a} {b}");
        }
    }

    #[test]
    fn saved_and_searched() {
        let c = Content { things: vec![known("automobile"), known("sunset_sunrise")], text: "test drive".into(), score: Some(0.25) };
        assert_eq!(Content::parse(c.line(7).trim_end_matches('\n')), Some((7, c.clone())));
        assert_eq!(Content::parse("0000000000000007\tautomobile\t0.1"), None, "a line that was cut");
        assert_eq!(Content::parse("0000000000000007\t\t\t"), Some((7, Content::default())));
        let find = |t: &str| asked(t, true).iter().all(|a| c.hit(a));
        assert!(find("car") && find("cars") && find("sunset") && find("test DRIVE") && find("automobile drive"));
        assert!(!find("boat") && !find("carnival"));
        assert!(!asked("car", false).iter().all(|a| c.hit(a)), "turned off");
    }

    #[test]
    fn search_is_quick_in_a_large_library() {
        let c = |n: usize| Content { things: vec![known("people"), known(if n % 9 == 0 { "waterfall" } else { "sky" })], text: "some written text".into(), score: None };
        let all: Vec<_> = (0..100_000).map(c).collect();
        let start = Instant::now();
        let asked = asked("waterfall people", true);
        let n = all.iter().filter(|c| asked.iter().all(|a| c.hit(a))).count();
        assert_eq!(n, 11_112);
        assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
    }

    #[test]
    fn system_sees_things_and_reads() {
        let mut px = mac::Pixels { size: [1200, 800], px: vec![egui::Color32::from_gray(20); 1200 * 800] };
        assert!(mac::write_text(&mut px, "BLESK 2026", [0.5, 0.5], 0.12, 1.0));
        let c = Content::see(&px);
        assert!(c.text.contains("blesk") && c.text.contains("2026"), "{c:?}");
    }
}
