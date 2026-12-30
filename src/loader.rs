//! Photos for full screen. Each goes through up to three stages:
//! first the camera's ready preview, then a sharp version for the display, and full resolution on zoom.

use crate::decode::{self, Decoded, Kind};
use crate::disk;
use crate::editor::{self, Hist};
use crate::mac::Info;
use crate::scan::Item;
use crate::settings;
use crate::thumbs::Version;
use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, TextureOptions, pos2};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage {
    Quick,
    Fine,
    Full,
    Info,
}

const TILE: usize = 2048;
/// A whole RAW from the network (even 50 MB) is downloaded only once the user stays on the photo a while.
const DWELL: Duration = Duration::from_millis(900);

pub struct Tile {
    pub tex: TextureHandle,
    /// Part of the photo (0 to 1) that the tile covers.
    pub part: Rect,
    pub uv: Rect,
}

#[derive(Default)]
pub struct Slot {
    pub preview: Option<TextureHandle>,
    /// No sharper version for the display will come.
    pub sharp: bool,
    pub size: [u32; 2],
    pub tiles: Vec<Tile>,
    pub full_done: bool,
    pub info: Option<Info>,
    /// Distribution of brightness and the share of pure black and overexposure.
    pub hist: Option<(Box<Hist>, [f32; 2])>,
    pub failed: bool,
    used: u64,
    /// Which settings the current image is from and since which change it is up to date.
    look: Version,
    changed: u64,
}

impl Slot {
    fn stale(&self, i: &Item) -> bool {
        self.look.stamp != i.stamp() || self.look.age < self.changed
    }
}

type Key = (u64, Stage);
type TileData = (ColorImage, Rect, Rect);

struct Done {
    key: Key,
    image: Option<Decoded>,
    tiles: Vec<TileData>,
    info: Option<Info>,
    hist: Option<(Box<Hist>, [f32; 2])>,
    /// The photo stopped being needed in the meantime, so the read was cancelled.
    dropped: bool,
    look: Version,
}

#[derive(Default)]
struct Queue {
    wanted: Vec<(Arc<Item>, Stage)>,
    busy: HashSet<Key>,
    /// What is still needed; other network reads get cancelled.
    live: HashSet<Key>,
    target: u32,
    closed: bool,
}

struct Shared {
    q: Mutex<Queue>,
    bell: Condvar,
}

pub struct Loader {
    shared: Arc<Shared>,
    inbox: Receiver<Done>,
    slots: HashMap<u64, Slot>,
    waiting: Vec<(u64, TileData)>,
    last: Vec<Key>,
    clock: u64,
    /// Since when the current photo has been on screen.
    since: (u64, Instant),
    /// How many neighbors are prepared ahead and how many photos stay in memory.
    pub ahead: usize,
    /// How many photos are on screen at once.
    pub together: usize,
    keep: usize,
}

fn memory_bytes() -> u64 {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const u8,
            out: *mut u64,
            len: *mut usize,
            new: *const u8,
            new_len: usize,
        ) -> i32;
    }
    let (mut v, mut n) = (0u64, 8usize);
    // SAFETY: the name is nul-terminated and the output is exactly eight bytes.
    unsafe { sysctlbyname(b"hw.memsize\0".as_ptr(), &mut v, &mut n, std::ptr::null(), 0) };
    v
}

impl Loader {
    pub fn new(ctx: &egui::Context) -> Self {
        let shared = Arc::new(Shared { q: Mutex::default(), bell: Condvar::new() });
        let (tx, inbox) = channel();
        // One more thread makes only quick previews: developing a RAW cannot be interrupted, and while
        // flipping fast all the others are busy with photos that are already gone.
        for quick_only in [false, false, false, false, true] {
            let (s, tx, ctx) = (shared.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || work(&s, &tx, &ctx, quick_only));
        }
        let plenty = memory_bytes() > 15_000_000_000;
        Self {
            shared,
            inbox,
            slots: HashMap::new(),
            waiting: Vec::new(),
            last: Vec::new(),
            clock: 0,
            since: (0, Instant::now()),
            together: 1,
            ahead: if plenty { 4 } else { 2 },
            keep: if plenty { 7 } else { 5 },
        }
    }

    pub fn slot(&self, id: u64) -> Option<&Slot> {
        self.slots.get(&id)
    }

    /// A just-edited photo: the editor's image is shown at once, a sharp one is added if needed.
    pub fn put(&mut self, i: &Item, tex: Option<TextureHandle>, size: [u32; 2], sharp: bool, age: u64) {
        self.clock += 1;
        let s = self.slots.entry(i.id).or_default();
        s.used = self.clock;
        s.changed = age;
        s.tiles.clear();
        s.full_done = false;
        if let Some(t) = tex {
            (s.preview, s.size, s.sharp, s.failed) = (Some(t), size, sharp, false);
            s.look = Version { stamp: i.stamp(), age };
        }
        self.waiting.retain(|w| w.0 != i.id);
        self.last.clear();
    }

    /// The settings are written, the image does not change.
    pub fn saved(&mut self, old: u64, new: u64, stamp: u64) {
        if let Some(mut s) = self.slots.remove(&old) {
            if s.look.age >= s.changed {
                s.look.stamp = stamp;
            }
            self.slots.insert(new, s);
        }
        self.waiting.iter_mut().filter(|w| w.0 == old).for_each(|w| w.0 = new);
        if self.since.0 == old {
            self.since.0 = new;
        }
        self.last.clear();
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(d) = self.inbox.try_recv() {
            if d.dropped {
                self.last.clear();
                continue;
            }
            self.clock += 1;
            let slot = self.slots.entry(d.key.0).or_default();
            slot.used = self.clock;
            if d.look.age < slot.changed && d.key.1 != Stage::Info {
                // Still made from the old settings.
                self.last.clear();
                continue;
            }
            match d.key.1 {
                Stage::Info => slot.info = Some(d.info.unwrap_or_default()),
                Stage::Full => {
                    slot.full_done = true;
                    if let Some(i) = &d.image {
                        slot.size = i.full;
                    }
                    self.waiting.extend(d.tiles.into_iter().map(|t| (d.key.0, t)));
                }
                stage => match d.image {
                    Some(i) => {
                        // A late quick preview must not overwrite the sharp version.
                        if stage == Stage::Fine || !slot.sharp || slot.look != d.look {
                            slot.look = d.look;
                            slot.hist = d.hist;
                            let img = ColorImage::new(i.px.size, i.px.px);
                            slot.preview = Some(ctx.load_texture("p", img, TextureOptions::LINEAR));
                            slot.size = i.full;
                            slot.sharp = stage == Stage::Fine || !i.soft;
                        }
                    }
                    None if stage == Stage::Fine => (slot.sharp, slot.look) = (true, d.look),
                    None => {
                        slot.failed = true;
                        slot.sharp = true;
                    }
                },
            }
        }
        // Full resolution is sent to the GPU in pieces so the window does not stutter.
        for (id, (img, part, uv)) in self.waiting.drain(..self.waiting.len().min(3)) {
            if let Some(s) = self.slots.get_mut(&id) {
                let tex = ctx.load_texture("d", img, TextureOptions::LINEAR);
                s.tiles.push(Tile { tex, part, uv });
            }
        }
        if !self.waiting.is_empty() {
            ctx.request_repaint();
        }
    }

    /// `near` is ordered from the most important photo; the first is the one on screen.
    /// Returns the time after which it should be called again.
    pub fn want(&mut self, near: &[Arc<Item>], target: u32, full: bool, info: bool) -> Option<Duration> {
        self.clock += 1;
        for i in near.iter().rev() {
            self.clock += 1;
            if let Some(s) = self.slots.get_mut(&i.id) {
                s.used = self.clock;
            }
        }
        let cur = near.first()?;
        // Neighbors with old settings are prepared anew; the open photo is just swapped.
        for i in &near[1..] {
            if self.slots.get(&i.id).is_some_and(|s| s.preview.is_some() && s.stale(i)) {
                self.slots.remove(&i.id);
            }
        }
        if let Some(s) = self.slots.get_mut(&cur.id).filter(|s| s.preview.is_some() && s.look.stamp != cur.stamp()) {
            s.tiles.clear();
            s.full_done = false;
        }
        if self.since.0 != cur.id {
            self.since = (cur.id, Instant::now());
        }
        let heavy = cur.remote && cur.kind == Kind::Raw;
        let wait = DWELL.saturating_sub(self.since.1.elapsed());
        let settled = !heavy || wait.is_zero();
        let again = (!settled).then_some(wait);
        // Full resolution is kept only for the photo on screen, it is over 100 MB.
        let seen = &near[..self.together.clamp(1, near.len())];
        let on_screen = |id: u64| seen.iter().any(|i| i.id == id);
        for (id, s) in &mut self.slots {
            if !on_screen(*id) && !s.tiles.is_empty() {
                s.tiles.clear();
                s.full_done = false;
            }
        }
        self.waiting.retain(|(id, _)| on_screen(*id));
        if self.slots.len() > self.keep.max(near.len()) {
            let mut old: Vec<_> = self.slots.iter().map(|(k, s)| (s.used, *k)).collect();
            old.sort_unstable();
            for (_, k) in old.iter().take(self.slots.len() - self.keep.max(near.len())) {
                self.slots.remove(k);
            }
        }

        let need = |i: &Arc<Item>, st: Stage| {
            let Some(s) = self.slots.get(&i.id) else { return st != Stage::Fine };
            match st {
                Stage::Quick => s.preview.is_none() && !s.failed,
                Stage::Fine => s.preview.is_some() && (!s.sharp || s.stale(i)),
                Stage::Full => !s.full_done && !s.failed,
                Stage::Info => s.info.is_none(),
            }
        };
        let mut list: Vec<(Arc<Item>, Stage)> = Vec::new();
        let mut push = |i: &Arc<Item>, st: Stage| {
            if need(i, st) {
                list.push((i.clone(), st));
            }
        };
        push(cur, Stage::Quick);
        for i in seen {
            if info {
                push(i, Stage::Info);
            }
            if full {
                push(i, Stage::Full);
            }
        }
        // From the network only what need not be read whole is prepared ahead, plus the two nearest.
        let light = |n: usize, i: &Arc<Item>| !i.remote || n < 2.max(self.together) || decode::cheap(i);
        near[1..].iter().take(2).for_each(|i| push(i, Stage::Quick));
        if settled {
            push(cur, Stage::Fine);
        }
        near[1..].iter().enumerate().skip(2).filter(|(n, i)| light(*n, i)).for_each(|(_, i)| push(i, Stage::Quick));
        let ahead = |n: usize, i: &Arc<Item>| !i.remote || (n == 0 && i.kind != Kind::Raw);
        near[1..].iter().enumerate().filter(|(n, i)| ahead(*n, i)).for_each(|(_, i)| push(i, Stage::Fine));

        let keys: Vec<Key> = list.iter().map(|(i, s)| (i.id, *s)).collect();
        if keys == self.last {
            return again;
        }
        if let Ok(mut q) = self.shared.q.lock() {
            q.live = keys.iter().copied().collect();
            q.wanted = list;
            q.target = target;
        }
        self.last = keys;
        self.shared.bell.notify_all();
        again
    }

    /// After the disk is reconnected, retries the failed photos.
    pub fn forgive(&mut self) {
        self.slots.retain(|_, s| !s.failed);
        self.last.clear();
    }

    /// After the photo is closed, frees memory except for the last one shown.
    pub fn rest(&mut self) {
        self.waiting.clear();
        self.last.clear();
        for s in self.slots.values_mut() {
            s.tiles.clear();
            s.full_done = false;
        }
        if let Ok(mut q) = self.shared.q.lock() {
            q.wanted.clear();
            q.live.clear();
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        if let Ok(mut q) = self.shared.q.lock() {
            q.closed = true;
        }
        self.shared.bell.notify_all();
    }
}

fn next(s: &Shared, quick_only: bool) -> Option<(Arc<Item>, Stage, u32)> {
    let mut q = s.q.lock().ok()?;
    loop {
        if q.closed {
            return None;
        }
        let fits = |st: Stage| !quick_only || matches!(st, Stage::Quick | Stage::Info);
        while let Some(at) = q.wanted.iter().position(|w| fits(w.1)) {
            let (i, st) = q.wanted.remove(at);
            if q.busy.insert((i.id, st)) {
                return Some((i, st, q.target));
            }
        }
        q = s.bell.wait(q).ok()?;
    }
}

fn work(s: &Shared, tx: &Sender<Done>, ctx: &egui::Context, quick_only: bool) {
    let cache = disk::cache_dir();
    while let Some((item, stage, target)) = next(s, quick_only) {
        let key = (item.id, stage);
        // The settings from the start of the work decide, so they do not mix with newer ones.
        let look = Version { stamp: item.stamp(), age: settings::age() };
        let live = || s.q.lock().is_ok_and(|q| !q.closed && q.live.contains(&key));
        let _front = item.remote.then(disk::front);
        let made = std::panic::catch_unwind(|| {
            let (mut tiles, mut info) = (Vec::new(), None);
            let early = settings::known(&item);
            // A cropped photo needs a bigger piece so that the cutout stays sharp.
            let target = early.as_ref().map_or(target, |s| s.reach(target));
            let dress = |d: Decoded| {
                let s = early.clone().unwrap_or_else(|| settings::of(&item));
                settings::dress(&item, &s, d)
            };
            let image = match stage {
                Stage::Info => {
                    info = decode::info(&item, &live);
                    None
                }
                Stage::Quick => decode::quick(&item, target, cache.as_deref().map(|dir| decode::Cache { dir, keep: decode::Keep::Whole }), &live).map(dress),
                Stage::Fine => decode::system(&item, target, None, &live).map(dress),
                Stage::Full => decode::system(&item, 40_000, None, &live)
                    .or_else(|| decode::quick(&item, 40_000, None, &live))
                    .map(|d| {
                        let mut d = dress(d);
                        tiles = split(&d.px.px, d.px.size);
                        d.px.px = Vec::new();
                        d
                    }),
            };
            (image, tiles, info)
        });
        let (image, tiles, info) = made.unwrap_or_default();
        let hist = image.as_ref().filter(|i| !i.px.px.is_empty()).map(|i| editor::histogram(&i.px));
        let dropped = item.remote && image.is_none() && info.is_none() && !live();
        let free = || {
            if let Ok(mut q) = s.q.lock() {
                q.busy.remove(&key);
            }
        };
        // The window may ask for cancelled work again right away, so it is released first.
        if dropped {
            free();
        }
        if tx.send(Done { key, image, tiles, info, hist, dropped, look }).is_err() {
            return;
        }
        if !dropped {
            free();
        }
        ctx.request_repaint();
    }
}

/// Splits the photo into tiles with a one-pixel overlap so there are no visible seams between them.
fn split(px: &[Color32], [w, h]: [usize; 2]) -> Vec<TileData> {
    let mut out = Vec::new();
    for y in (0..h).step_by(TILE) {
        for x in (0..w).step_by(TILE) {
            let (x1, y1) = ((x + TILE).min(w), (y + TILE).min(h));
            let (bx, by) = (x.saturating_sub(1), y.saturating_sub(1));
            let (ex, ey) = ((x1 + 1).min(w), (y1 + 1).min(h));
            let (tw, th) = (ex - bx, ey - by);
            let mut data = Vec::with_capacity(tw * th);
            for row in by..ey {
                data.extend_from_slice(&px[row * w + bx..row * w + ex]);
            }
            let f = |v: usize, of: usize| v as f32 / of as f32;
            out.push((
                ColorImage::new([tw, th], data),
                Rect::from_min_max(pos2(f(x, w), f(y, h)), pos2(f(x1, w), f(y1, h))),
                Rect::from_min_max(
                    pos2(f(x - bx, tw), f(y - by, th)),
                    pos2(f(x1 - bx, tw), f(y1 - by, th)),
                ),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_thread_skips_developing() {
        let item = |n: &str| Arc::new(crate::scan::make_item(n.into(), 1, 1, 1, 1, false).unwrap());
        let (a, b) = (item("/x/a.arw"), item("/x/b.arw"));
        let wanted = vec![(a.clone(), Stage::Fine), (a.clone(), Stage::Full), (b.clone(), Stage::Quick)];
        let s = Shared { q: Mutex::new(Queue { wanted, ..Queue::default() }), bell: Condvar::new() };
        let got = next(&s, true).unwrap();
        assert_eq!((got.0.id, got.1), (b.id, Stage::Quick));
        // The work it cannot do stays in order for the others.
        assert_eq!(next(&s, false).unwrap().1, Stage::Fine);
        assert_eq!(next(&s, false).unwrap().1, Stage::Full);
    }

    #[test]
    fn tiles_cover_everything() {
        let (w, h) = (5000, 3000);
        let t = split(&vec![Color32::BLACK; w * h], [w, h]);
        assert_eq!(t.len(), 6);
        let area: f32 = t.iter().map(|(_, p, _)| p.area()).sum();
        assert!((area - 1.0).abs() < 1e-4);
        assert!(t.iter().all(|(i, _, _)| i.width() <= TILE + 2 && i.height() <= TILE + 2));
    }
}
