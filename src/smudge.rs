//! Photos taken through a dirty lens, fog or a window: macOS 27 tells how likely it is. It is found out only when
//! somebody picks that filter, and remembered.

use crate::app::{App, Filter, Indexer, index_calmly};
use crate::decode::Kind;
use crate::helper::Talk;
use crate::scan::Item;
use crate::{content, disk, people};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const FILE: &str = "hazy.txt";
const SIDE: usize = 1024;
/// Clean photos stay near zero, smudged ones near one.
const LIKELY: f32 = 0.5;

/// One helper for all threads; it ends together with the work.
static TALK: Mutex<Option<Talk>> = Mutex::new(None);
/// Somebody waits for the answers.
static WANTED: AtomicBool = AtomicBool::new(false);

fn hang_up() {
    WANTED.store(false, Relaxed);
    // When a thread is just talking, it hangs up itself.
    if let Ok(mut t) = TALK.try_lock() {
        *t = None;
    }
}

#[derive(Default)]
pub struct Hazy {
    all: HashMap<u64, f32>,
    loaded: bool,
    reader: Option<Indexer<(u64, f32)>>,
    asked: bool,
    pub left: usize,
}

fn read(i: &Arc<Item>) -> Option<(u64, f32)> {
    let px = content::picture(i)?.shrunk(SIDE);
    let mut talk = TALK.lock().ok()?;
    if talk.is_none() && WANTED.load(Relaxed) {
        *talk = Talk::start(people::helper()?, "smudge");
    }
    let answer = talk.as_mut()?.show(&px);
    if answer.is_none() || !WANTED.load(Relaxed) {
        *talk = None;
    }
    // What the helper can't judge gets no value and is tried another time.
    let v: f32 = answer?.strip_prefix("U\t")?.parse().ok()?;
    // The same number as the one remembered on the disk.
    Some((i.id, (v * 100.0).round() / 100.0))
}

fn load() -> HashMap<u64, f32> {
    let text = disk::cache_dir().and_then(|d| std::fs::read_to_string(d.join(FILE)).ok()).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once(' ')).filter_map(|(id, v)| Some((u64::from_str_radix(id, 16).ok()?, v.parse().ok()?))).collect()
}

fn save(new: &[(u64, f32)]) {
    let Some(f) = disk::cache_dir().map(|d| d.join(FILE)) else { return };
    let text: String = new.iter().map(|(id, v)| format!("{id:016x} {v:.2}\n")).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

impl Hazy {
    /// Another folder or other files in it.
    pub fn again(&mut self) {
        if self.reader.is_some() {
            hang_up();
        }
        (self.reader, self.asked, self.left) = (None, false, 0);
    }

    pub fn busy(&self) -> bool {
        self.reader.is_some() || !self.asked
    }

    pub fn holds(&self, id: u64) -> bool {
        self.all.get(&id).is_some_and(|v| *v > LIKELY)
    }

    /// The file of the photo has changed, the picture has not.
    pub fn carry(&mut self, old: u64, new: u64) {
        if let Some(v) = self.all.remove(&old) {
            save(&[(new, v)]);
            self.all.insert(new, v);
        }
    }
}

impl App {
    pub fn read_hazy(&mut self, ctx: &egui::Context) {
        let h = &mut self.hazy;
        if self.filter != Filter::Hazy {
            if h.reader.is_some() {
                h.again();
            }
            return;
        }
        if !h.asked && !self.scanning {
            h.asked = true;
            if !std::mem::replace(&mut h.loaded, true) {
                h.all = load();
            }
            let behind: HashSet<u64> = self.pairs.values().map(|i| i.id).collect();
            let missing: Vec<_> =
                self.items.iter().filter(|i| i.kind != Kind::Video && !behind.contains(&i.id) && !h.all.contains_key(&i.id)).cloned().collect();
            h.left = missing.len();
            WANTED.store(true, Relaxed);
            h.reader = Some(index_calmly(missing, ctx.clone(), read));
        }
        let Some(r) = &h.reader else { return };
        let (got, ended) = r.take();
        h.left = h.left.saturating_sub(got.len());
        let news = ended || got.iter().any(|g| g.1 > LIKELY);
        if !got.is_empty() {
            save(&got);
            h.all.extend(got);
        }
        if ended {
            (h.reader, h.left) = (None, 0);
            hang_up();
        }
        if news && self.viewer.is_none() {
            self.refresh();
        }
    }
}
