//! Thumbnails: made on several threads, stored on disk and in GPU memory.
//! What is on screen right now always has priority.

use crate::decode;
use crate::decode::{Decoded, Meta};
use crate::disk;
use crate::mac::{Pixels, Source};
use crate::scan::Item;
use crate::settings;
use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longer side of a thumbnail in pixels.
pub const THUMB_PX: u32 = 400;
/// A bigger tier for enlarged thumbnails on high-density displays.
pub const LARGE_PX: u32 = 800;
/// A tiny version that stays in memory for the whole folder.
const MINI_PX: usize = 128;
/// JPEG quality in the disk cache.
pub const CACHE_QUALITY: f64 = 0.7;
const GPU_BYTES: usize = 700 << 20;
const MINI_LIMIT: usize = 6000;
const DISK_BYTES: u64 = 4 << 30;
/// After this much is saved it is time to look whether there is not too much.
const CHECK_BYTES: u64 = 512 << 20;
/// How many network photos are prepared ahead at once.
const REMOTE_IDLE: usize = 3;
/// Finished thumbnails that may wait for the window. When it does not take them, no more are made:
/// otherwise they would fill the whole memory.
const WAITING: usize = 48;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tier {
    /// Only the tiny version, made ahead for the whole folder.
    Mini,
    Normal,
    Large,
}

type Key = (u64, Tier);

#[derive(Default)]
struct Queue {
    wanted: Vec<(Arc<Item>, Tier)>,
    idle: Vec<Arc<Item>>,
    busy: HashSet<Key>,
    /// What is still on screen; downloading of the rest gets cancelled.
    live: HashSet<Key>,
    idle_busy: usize,
    closed: bool,
}

struct Shared {
    q: Mutex<Queue>,
    bell: Condvar,
    cache: Option<PathBuf>,
    idle_limit: usize,
}

struct Done {
    key: Key,
    image: Option<(Pixels, Pixels)>,
    meta: Option<Meta>,
    /// Left the screen in the meantime, so the read was cancelled.
    dropped: bool,
    look: Version,
}

/// Which settings a picture was made from: the .xmp file and the order of changes in the program.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Version {
    pub stamp: u64,
    pub age: u64,
}

struct Tex {
    handle: TextureHandle,
    used: u64,
    bytes: usize,
    look: Version,
}

pub struct Thumbs {
    shared: Arc<Shared>,
    inbox: Receiver<Done>,
    big: HashMap<Key, Tex>,
    mini: HashMap<u64, Tex>,
    failed: HashSet<u64>,
    /// Dates and dimensions obtained while making thumbnails.
    pub metas: Vec<(u64, Meta)>,
    bytes: usize,
    frame: u64,
    /// What we asked for last; the same request is not sent again.
    last: Vec<Key>,
    /// Since which settings change a photo's pictures are up to date.
    changed: HashMap<u64, u64>,
}

pub fn workers() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    // The rest of the CPU is left to the window and the system.
    (cores * 2 / 3).clamp(3, 12)
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let n = workers();
        let shared = Arc::new(Shared {
            q: Mutex::default(),
            bell: Condvar::new(),
            cache: disk::cache_dir(),
            idle_limit: (n / 2).max(1),
        });
        let (tx, inbox) = sync_channel(WAITING);
        for _ in 0..n {
            let (s, tx, ctx) = (shared.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || work(&s, &tx, &ctx));
        }
        if let Some(dir) = shared.cache.clone() {
            std::thread::spawn(move || prune(&dir, DISK_BYTES));
        }
        Self {
            shared,
            inbox,
            big: HashMap::new(),
            mini: HashMap::new(),
            failed: HashSet::new(),
            metas: Vec::new(),
            bytes: 0,
            frame: 0,
            last: Vec::new(),
            changed: HashMap::new(),
        }
    }

    /// The photo has different settings. The old thumbnail stays visible until the new one is ready.
    pub fn renew(&mut self, id: u64, age: u64) {
        self.changed.insert(id, age);
        self.last.clear();
    }

    /// The settings are written; `old` and `new` differ when they were written into the photo itself.
    pub fn saved(&mut self, old: u64, new: u64, stamp: u64) {
        if let Some(a) = self.changed.remove(&old) {
            self.changed.insert(new, a);
        }
        let mine = |t: &Tex, changed: &HashMap<u64, u64>| t.look.age >= changed.get(&new).copied().unwrap_or(0);
        for tier in [Tier::Normal, Tier::Large] {
            if let Some(mut t) = self.big.remove(&(old, tier)) {
                if mine(&t, &self.changed) {
                    t.look.stamp = stamp;
                }
                self.big.insert((new, tier), t);
            }
        }
        if let Some(mut t) = self.mini.remove(&old) {
            if mine(&t, &self.changed) {
                t.look.stamp = stamp;
            }
            self.mini.insert(new, t);
        }
        self.last.clear();
    }

    /// Is the thumbnail made from the current settings?
    fn has(&self, i: &Item, tier: Tier) -> bool {
        let t = if tier == Tier::Mini { self.mini.get(&i.id) } else { self.big.get(&(i.id, tier)) };
        t.is_some_and(|t| t.look.stamp == i.stamp() && t.look.age >= self.changed.get(&i.id).copied().unwrap_or(0))
    }

    /// Takes over finished thumbnails. A time cap keeps scrolling smooth.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(4) {
            let Ok(d) = self.inbox.try_recv() else { return };
            if d.dropped || d.look.age < self.changed.get(&d.key.0).copied().unwrap_or(0) {
                self.last.clear();
                continue;
            }
            if let Some(m) = d.meta {
                self.metas.push((d.key.0, m));
            }
            let Some((image, mini)) = d.image else {
                self.failed.insert(d.key.0);
                continue;
            };
            let used = self.frame;
            if self.mini.get(&d.key.0).is_none_or(|t| t.look != d.look) {
                self.mini.insert(d.key.0, upload(ctx, mini, used, d.look));
            }
            if d.key.1 != Tier::Mini {
                let t = upload(ctx, image, used, d.look);
                self.bytes += t.bytes;
                if let Some(old) = self.big.insert(d.key, t) {
                    self.bytes -= old.bytes;
                }
            }
            self.evict();
        }
        // The rest gets its turn in the next frame.
        ctx.request_repaint();
    }

    fn evict(&mut self) {
        if self.bytes > GPU_BYTES {
            let mut old: Vec<_> = self.big.iter().map(|(k, t)| (t.used, *k)).collect();
            old.sort_unstable_by_key(|o| o.0);
            for (used, k) in old {
                if self.bytes < GPU_BYTES * 3 / 4 || used + 2 > self.frame {
                    break;
                }
                if let Some(t) = self.big.remove(&k) {
                    self.bytes -= t.bytes;
                }
            }
        }
        if self.mini.len() > MINI_LIMIT {
            let mut old: Vec<_> = self.mini.iter().map(|(k, t)| (t.used, *k)).collect();
            old.sort_unstable();
            for (_, k) in old.into_iter().take(MINI_LIMIT / 8) {
                self.mini.remove(&k);
            }
        }
    }

    /// The best picture available right now, and its size in pixels.
    pub fn best(&mut self, id: u64, tier: Tier) -> Option<(TextureId, egui::Vec2)> {
        let order: &[Tier] = match tier {
            Tier::Large => &[Tier::Large, Tier::Normal],
            Tier::Normal => &[Tier::Normal, Tier::Large],
            Tier::Mini => &[],
        };
        let frame = self.frame;
        for t in order {
            if let Some(x) = self.big.get_mut(&(id, *t)) {
                x.used = frame;
                return Some((x.handle.id(), x.handle.resolution_vec2()));
            }
        }
        if let Some(x) = self.mini.get_mut(&id) {
            x.used = frame;
            return Some((x.handle.id(), x.handle.resolution_vec2()));
        }
        if tier == Tier::Mini {
            return self.best_big(id);
        }
        None
    }

    fn best_big(&mut self, id: u64) -> Option<(TextureId, egui::Vec2)> {
        let x = self.big.get(&(id, Tier::Normal)).or_else(|| self.big.get(&(id, Tier::Large)))?;
        Some((x.handle.id(), x.handle.resolution_vec2()))
    }

    pub fn failed(&self, id: u64) -> bool {
        self.failed.contains(&id)
    }

    /// What is needed right now, most important first.
    pub fn want(&mut self, list: impl Iterator<Item = (Arc<Item>, Tier)>) {
        let list: Vec<_> = list.collect();
        // From the network, tiny thumbnails of all first, sharp ones after: you see at once what is where.
        let first: Vec<_> = list
            .iter()
            .filter(|(i, t)| i.remote && *t != Tier::Mini && !self.has(i, *t))
            .map(|(i, _)| (i.clone(), Tier::Mini))
            .collect();
        let wanted: Vec<_> = first
            .into_iter()
            .chain(list)
            .filter(|(i, t)| {
                !self.failed.contains(&i.id) && !self.has(i, *t)
            })
            .collect();
        let keys: Vec<Key> = wanted.iter().map(|(i, t)| (i.id, *t)).collect();
        if keys == self.last {
            return;
        }
        self.last = keys;
        if let Ok(mut q) = self.shared.q.lock() {
            q.live = self.last.iter().copied().collect();
            q.wanted = wanted;
        }
        self.shared.bell.notify_all();
    }

    /// The whole folder, for unhurried processing in the background.
    pub fn prepare(&mut self, items: Vec<Arc<Item>>) {
        let mut items = items;
        items.retain(|i| !self.has(i, Tier::Mini) && !self.failed.contains(&i.id));
        if let Ok(mut q) = self.shared.q.lock() {
            q.idle = items;
            // Taken from the end.
            q.idle.reverse();
            let extra = q.idle.len().saturating_sub(MINI_LIMIT * 3 / 4);
            q.idle.drain(..extra);
        }
        self.shared.bell.notify_all();
    }

    /// Ready tiny ones, those waiting to be made ahead, and wanted ones.
    #[cfg(test)]
    pub fn state(&self) -> [usize; 4] {
        let q = self.shared.q.lock().unwrap();
        [self.mini.len(), q.idle.len(), q.wanted.len(), self.failed.len()]
    }

    /// The folder was reloaded: what failed before (disconnected NAS) is tried once more.
    pub fn forgive(&mut self) {
        self.failed.clear();
        self.last.clear();
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        if let Ok(mut q) = self.shared.q.lock() {
            q.closed = true;
        }
        self.shared.bell.notify_all();
    }
}

fn upload(ctx: &egui::Context, p: Pixels, used: u64, look: Version) -> Tex {
    let bytes = p.px.len() * 4;
    let handle = ctx.load_texture("t", ColorImage::new(p.size, p.px), TextureOptions::LINEAR);
    Tex { handle, used, bytes, look }
}

fn next(s: &Shared) -> Option<(Arc<Item>, Tier, bool)> {
    let mut q = s.q.lock().ok()?;
    loop {
        if q.closed {
            return None;
        }
        while !q.wanted.is_empty() {
            let (item, tier) = q.wanted.remove(0);
            if q.busy.insert((item.id, tier)) {
                return Some((item, tier, false));
            }
        }
        let limit = if q.idle.last().is_some_and(|i| i.remote) { REMOTE_IDLE } else { s.idle_limit };
        if q.idle_busy < limit
            && let Some(item) = q.idle.pop()
        {
            if q.busy.insert((item.id, Tier::Mini)) {
                q.idle_busy += 1;
                return Some((item, Tier::Mini, true));
            }
            continue;
        }
        q = s.bell.wait(q).ok()?;
    }
}

fn work(s: &Shared, tx: &SyncSender<Done>, ctx: &egui::Context) {
    while let Some((item, tier, idle)) = next(s) {
        // A bad file must not bring down the thread.
        let key = (item.id, tier);
        let look = Version { stamp: item.stamp(), age: settings::age() };
        let live = || idle || !item.remote || s.q.lock().is_ok_and(|q| !q.closed && q.live.contains(&key));
        let made = std::panic::catch_unwind(|| make(&item, tier, s.cache.as_deref(), !idle, &live)).ok().flatten();
        let dropped = made.is_none() && !live();
        let (image, meta) = match made {
            Some((p, meta)) => {
                let mini = p.shrunk(MINI_PX);
                // Only the tiny one is kept, the rest would wait in memory for nothing.
                let p = if tier == Tier::Mini { Pixels { size: [0, 0], px: Vec::new() } } else { p };
                (Some((p, mini)), meta)
            }
            None => (None, None),
        };
        if let Ok(mut q) = s.q.lock() {
            q.busy.remove(&key);
            if idle {
                q.idle_busy -= 1;
            }
        }
        if tx.send(Done { key, image, meta, dropped, look }).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// A thumbnail from disk, or a new one from the original file.
pub fn make(
    item: &Item,
    tier: Tier,
    cache: Option<&std::path::Path>,
    urgent: bool,
    go: &dyn Fn() -> bool,
) -> Option<(Pixels, Option<Meta>)> {
    // The settings from the start of the work decide, so they do not mix with newer ones.
    let early = settings::known(item);
    let reach = early.as_ref().map_or(THUMB_PX, |s| s.reach(THUMB_PX));
    let px = if tier == Tier::Large || reach > THUMB_PX * 3 / 2 { LARGE_PX } else { THUMB_PX };
    let d = plain(item, tier, px, cache, urgent, go)?;
    let s = early.unwrap_or_else(|| disk::in_turn(item.remote, urgent, || settings::of(item)));
    let d = settings::dress(item, &s, d);
    Some((d.px, d.meta))
}

fn plain(
    item: &Item,
    tier: Tier,
    px: u32,
    cache: Option<&std::path::Path>,
    urgent: bool,
    go: &dyn Fn() -> bool,
) -> Option<Decoded> {
    let file = cache.map(|d| decode::thumb_file(d, item, px));
    if let Some(f) = &file
        && f.exists()
        && let Some(p) = Source::from_path(f).and_then(|s| s.thumbnail(px)?.pixels(None))
    {
        let full = p.size.map(|n| n as u32);
        return Some(Decoded { px: p, full, soft: false, meta: None, turn: 0, own: item.kind == decode::Kind::Raw && item.ext != "dng" });
    }
    let keep = cache.map(|dir| decode::Cache { dir, keep: if urgent { decode::Keep::Shown } else { decode::Keep::Small } });
    decode::saved(item, px, cache).or_else(|| {
        disk::in_turn(item.remote, urgent, || {
            if !go() {
                return None;
            }
            if item.remote && tier == Tier::Mini {
                decode::small(item, px, keep, go)
            } else {
                decode::quick(item, px, keep, go)
            }
        })
    })
}

/// Something was saved; the limit is watched all the time, not only at start.
pub fn added(dir: &std::path::Path, bytes: u64) {
    static NEW: AtomicU64 = AtomicU64::new(0);
    if NEW.fetch_add(bytes, Relaxed) + bytes > CHECK_BYTES && NEW.swap(0, Relaxed) > CHECK_BYTES {
        let dir = dir.to_owned();
        std::thread::spawn(move || {
            crate::mac::give_way();
            prune(&dir, DISK_BYTES);
        });
    }
}

/// Bytes taken by all saved previews and by the large ones among them.
type Taken = (u64, u64);

/// Counts and deletes saved previews in the background.
#[derive(Default)]
pub struct Room {
    inbox: Option<Receiver<Taken>>,
    pub taken: Option<Taken>,
    asked: Option<Instant>,
}

fn is_large(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.ends_with("-v.preview"))
}

fn count(dir: &std::path::Path, delete: bool) -> Taken {
    let mut sum = (0, 0);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, large) = (e.path(), is_large(&e.file_name()));
        if !path.extension().is_some_and(|x| x == "jpg" || x == "preview") || (large && delete && std::fs::remove_file(&path).is_ok()) {
            continue;
        }
        let len = e.metadata().map_or(0, |m| m.len());
        sum = (sum.0 + len, sum.1 + if large { len } else { 0 });
    }
    sum
}

impl Room {
    /// Called while the settings are open.
    pub fn look(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.inbox.as_ref().and_then(|i| i.try_recv().ok()) {
            (self.taken, self.inbox) = (Some(t), None);
        }
        if self.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            self.start(ctx, false);
        }
    }

    /// The large ones are read again from the network when a photo is opened, so nothing is lost.
    pub fn delete_large(&mut self, ctx: &egui::Context) {
        self.start(ctx, true);
    }

    fn start(&mut self, ctx: &egui::Context, delete: bool) {
        let Some(dir) = disk::cache_dir() else { return };
        let (tx, rx) = channel();
        (self.inbox, self.asked) = (Some(rx), Some(Instant::now()));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(count(&dir, delete));
            ctx.request_repaint();
        });
    }
}

/// Deletes the oldest saved thumbnails when there are too many.
fn prune(dir: &std::path::Path, limit: u64) {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jpg" || x == "preview"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= limit {
        return;
    }
    files.sort();
    for (_, len, path) in files {
        if total <= limit * 3 / 4 {
            return;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window is busy and takes nothing: thumbnails must not pile up in memory.
    #[test]
    fn finished_ones_do_not_pile_up() {
        let dir = std::env::temp_dir().join(format!("blesk-pile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let px = Pixels { size: [60, 40], px: vec![egui::Color32::GRAY; 2400] };
        let items: Vec<_> = (0..300u64)
            .map(|n| {
                let path = dir.join(format!("{n}.jpg"));
                assert!(crate::mac::save_edited(&px, &path, &path));
                Arc::new(crate::scan::make_item(path, n + 1, 1, 1, 1, false).unwrap())
            })
            .collect();
        let ctx = egui::Context::default();
        let mut t = Thumbs::new(&ctx);
        for _ in 0..20 {
            t.prepare(items.clone());
            std::thread::sleep(Duration::from_millis(50));
        }
        let waiting = t.inbox.try_iter().count();
        // Those that were blocked put theirs in while the others are being counted.
        assert!((1..=WAITING + 2 * workers()).contains(&waiting), "{waiting}");
        // Once the window has time again, everything gets done.
        let start = Instant::now();
        while t.mini.len() < items.len() && start.elapsed() < Duration::from_secs(10) {
            t.prepare(items.clone());
            for _ in 0..10 {
                t.poll(&ctx);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(t.mini.len(), items.len());
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oldest_previews_are_deleted() {
        let dir = std::env::temp_dir().join(format!("blesk-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = std::time::SystemTime::UNIX_EPOCH;
        for n in 0..10u64 {
            let f = std::fs::File::create(dir.join(format!("{n}-v.preview"))).unwrap();
            f.set_len(100).unwrap();
            f.set_modified(start + Duration::from_secs(n)).unwrap();
        }
        std::fs::write(dir.join("details.txt"), [0; 5000]).unwrap();
        assert_eq!(count(&dir, false), (1000, 1000));
        prune(&dir, 1000);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 11, "it is within the limit");
        prune(&dir, 800);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        std::fs::write(dir.join("a-400.jpg"), [0; 50]).unwrap();
        assert_eq!((count(&dir, true), std::fs::read_dir(&dir).unwrap().count()), ((50, 0), 2), "only large previews are deleted");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, ["4-v.preview", "5-v.preview", "6-v.preview", "7-v.preview", "8-v.preview", "9-v.preview", "details.txt"]);
    }
}
