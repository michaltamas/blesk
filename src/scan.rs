//! Reading folders. Contents are read with a bulk system call that returns names,
//! sizes and dates at once, so even thousands of photos cause no delay.

use crate::decode::{Kind, kind_of};
use crate::disk;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_int, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark, is_nfc};

#[derive(Debug)]
pub struct Item {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    /// Name in lowercase and without diacritics, for searching and sorting.
    pub fold: String,
    pub ext: String,
    pub kind: Kind,
    pub size: u64,
    pub created: i64,
    pub modified: i64,
    pub added: i64,
    /// Lives on a network disk.
    pub remote: bool,
    /// Fingerprint without the path: a rating finds the photo even after a move to another folder.
    pub mark: u64,
    /// RAW from the same shutter press (network only). Its preview is a fraction of the JPG's size.
    pub twin: Option<Arc<Item>>,
    /// The .xmp settings file that lies next to the photo.
    pub side: Option<Side>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Side {
    pub path: PathBuf,
    /// Changes when the file changes.
    pub stamp: u64,
}

impl Side {
    pub fn new(path: PathBuf, modified: i64, size: u64) -> Self {
        let stamp = hash(&[path.as_os_str().as_encoded_bytes(), &modified.to_le_bytes(), &size.to_le_bytes()]);
        Self { path, stamp }
    }
}

impl Item {
    /// Fingerprint of the settings file; 0 when the photo has none.
    pub fn stamp(&self) -> u64 {
        self.side.as_ref().map_or(0, |s| s.stamp)
    }
}

#[derive(Debug, Clone)]
pub struct Folder {
    pub path: PathBuf,
    pub name: String,
    pub fold: String,
}

#[derive(Default)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
    created: i64,
    modified: i64,
    added: i64,
}

#[derive(Default, Clone)]
pub struct Listing {
    pub folders: Vec<Folder>,
    pub items: Vec<Arc<Item>>,
}

pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).collect()
}

pub fn display_name(s: &str) -> String {
    if is_nfc(s) { s.to_owned() } else { s.nfc().collect() }
}

/// Packages, which Finder shows as a single file, are not entered.
fn is_package(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(
        ext.as_str(),
        "app" | "photoslibrary" | "lrdata" | "lrlibrary" | "bundle" | "framework" | "aplibrary" | "plugin"
    )
}

pub fn hash(parts: &[&[u8]]) -> u64 {
    // FNV-1a: the same result even after a program update, because it names files on disk.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for p in parts {
        for b in *p {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
        h = (h ^ 0xff).wrapping_mul(0x100_0000_01b3);
    }
    h
}

pub fn make_item(
    path: PathBuf,
    size: u64,
    created: i64,
    modified: i64,
    added: i64,
    remote: bool,
) -> Option<Item> {
    let name = display_name(&path.file_name()?.to_string_lossy());
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let kind = kind_of(&ext)?;
    let id = hash(&[
        path.as_os_str().as_encoded_bytes(),
        &modified.to_le_bytes(),
        &size.to_le_bytes(),
    ]);
    let mark = hash(&[name.as_bytes(), &modified.to_le_bytes(), &size.to_le_bytes()]);
    let fold = fold(&name);
    Some(Item { id, fold, name, ext, kind, size, created, modified, added, path, remote, mark, twin: None, side: None })
}

#[repr(C)]
struct AttrList {
    count: u16,
    reserved: u16,
    common: u32,
    vol: u32,
    dir: u32,
    file: u32,
    fork: u32,
}

unsafe extern "C" {
    fn getattrlistbulk(fd: c_int, list: *mut AttrList, buf: *mut c_void, len: usize, opt: u64) -> c_int;
}

const NAME: u32 = 0x1;
const OBJTYPE: u32 = 0x8;
const CRTIME: u32 = 0x200;
const MODTIME: u32 = 0x400;
const ADDED: u32 = 0x1000_0000;
const ERROR: u32 = 0x2000_0000;
const RETURNED: u32 = 0x8000_0000;
const DATALEN: u32 = 0x200;

fn bulk(path: &Path) -> Option<Vec<Entry>> {
    let dir = File::open(path).ok()?;
    let mut list = AttrList {
        count: 5,
        reserved: 0,
        common: RETURNED | NAME | ERROR | OBJTYPE | CRTIME | MODTIME | ADDED,
        vol: 0,
        dir: 0,
        file: DATALEN,
        fork: 0,
    };
    // Aligned to 8 bytes; 256 kB holds about two thousand entries at once.
    let mut buf = vec![0u64; 32 * 1024];
    let mut out = Vec::new();
    loop {
        let n = unsafe {
            getattrlistbulk(
                dir.as_raw_fd(),
                &mut list,
                buf.as_mut_ptr().cast(),
                buf.len() * 8,
                0,
            )
        };
        if n < 0 {
            return None;
        }
        if n == 0 {
            return Some(out);
        }
        // SAFETY: a u64 array can be read as bytes.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len() * 8) };
        let mut at = 0;
        for _ in 0..n {
            let len = u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
            if let Some(e) = parse(bytes.get(at..at + len)?, path) {
                out.push(e);
            }
            at += len;
        }
    }
}

fn parse(b: &[u8], parent: &Path) -> Option<Entry> {
    let u32_at = |p: usize| Some(u32::from_ne_bytes(b.get(p..p + 4)?.try_into().ok()?));
    let i64_at = |p: usize| Some(i64::from_ne_bytes(b.get(p..p + 8)?.try_into().ok()?));
    let common = u32_at(4)?;
    let file = u32_at(16)?;
    let mut p = 24;
    if common & ERROR != 0 {
        if u32_at(p)? != 0 {
            return None;
        }
        p += 4;
    }
    let mut e = Entry::default();
    if common & NAME != 0 {
        let start = p.checked_add_signed(u32_at(p)? as i32 as isize)?;
        let c = CStr::from_bytes_until_nul(b.get(start..)?).ok()?;
        e.name = c.to_str().ok()?.to_owned();
        p += 8;
    }
    if e.name.is_empty() || e.name.starts_with('.') {
        return None;
    }
    let mut kind = 1;
    if common & OBJTYPE != 0 {
        kind = u32_at(p)?;
        p += 4;
    }
    for (bit, slot) in [(CRTIME, &mut e.created), (MODTIME, &mut e.modified), (ADDED, &mut e.added)] {
        if common & bit != 0 {
            *slot = i64_at(p)?;
            p += 16;
        }
    }
    if file & DATALEN != 0 {
        e.size = i64_at(p)?.max(0) as u64;
    }
    match kind {
        1 => {}
        2 => e.dir = true,
        // Link: what matters is what it points to.
        5 => {
            let m = std::fs::metadata(parent.join(&e.name)).ok()?;
            e.dir = m.is_dir();
            e.size = m.len();
        }
        _ => return None,
    }
    Some(e)
}

pub fn seconds(t: std::io::Result<SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// A slower way that works everywhere (some network disks cannot do bulk reads).
fn plain(path: &Path) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(path).ok()?.flatten() {
        let Ok(name) = e.file_name().into_string() else { continue };
        if name.starts_with('.') {
            continue;
        }
        let Ok(m) = std::fs::metadata(e.path()) else { continue };
        out.push(Entry {
            name,
            dir: m.is_dir(),
            size: m.len(),
            created: seconds(m.created()),
            modified: seconds(m.modified()),
            added: seconds(m.created()),
        });
    }
    Some(out)
}

/// Over the network the system asks for each file's size and dates separately, one by one (6 ms per
/// file on a home NAS). We ask from several threads at once; the system remembers the answers for
/// a while and the bulk listing uses them right away. More than 16 requests at once slowed the NAS.
fn ask_ahead(path: &Path) {
    const ASKS: usize = 16;
    let Ok(dir) = std::fs::read_dir(path) else { return };
    let names: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    let at = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..ASKS.min(names.len()) {
            s.spawn(|| {
                while let Some(p) = names.get(at.fetch_add(1, Ordering::Relaxed)) {
                    let _ = std::fs::symlink_metadata(p);
                }
            });
        }
    });
}

pub fn list(path: &Path) -> Option<Listing> {
    let remote = disk::is_remote(path);
    if remote {
        ask_ahead(path);
    }
    let entries = bulk(path).or_else(|| plain(path))?;
    if remote && !disk::SIMULATE.load(Ordering::Relaxed) {
        remember(path, &entries);
    }
    Some(build(path, entries, remote))
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |x| x.0)
}

fn build(path: &Path, entries: Vec<Entry>, remote: bool) -> Listing {
    let mut out = Listing::default();
    let mut photos = Vec::new();
    let mut sides = HashMap::new();
    for e in entries {
        let full = path.join(&e.name);
        if !e.dir && e.name.len() > 4 && e.name.as_bytes()[e.name.len() - 4..].eq_ignore_ascii_case(b".xmp") {
            let name = fold(&e.name);
            sides.insert(stem(&name).to_owned(), Side::new(full, e.modified, e.size));
            continue;
        }
        if e.dir {
            if !is_package(&e.name) {
                let name = display_name(&e.name);
                out.folders.push(Folder { fold: fold(&name), name, path: full });
            }
        } else if let Some(i) = make_item(full, e.size, e.created, e.modified, e.added, remote) {
            photos.push(i);
        }
    }
    // The short clip an iPhone keeps with a Live Photo is a part of that photo.
    if photos.iter().any(|i| i.kind == Kind::Video) {
        let still: HashSet<String> =
            photos.iter().filter(|i| matches!(i.ext.as_str(), "heic" | "jpg" | "jpeg")).map(|i| stem(&i.fold).to_owned()).collect();
        photos.retain(|i| i.ext != "mov" || !still.contains(stem(&i.fold)));
    }
    let raws: HashMap<String, Arc<Item>> = photos
        .iter()
        .filter(|i| remote && i.kind == Kind::Raw)
        .filter_map(|i| {
            let copy = make_item(i.path.clone(), i.size, i.created, i.modified, i.added, true)?;
            Some((stem(&i.fold).to_owned(), Arc::new(copy)))
        })
        .collect();
    // An .xmp file belongs to the RAW; to another photo only when there is no RAW of the same name.
    let taken: HashSet<String> = if sides.is_empty() {
        HashSet::new()
    } else {
        let raw = |i: &&Item| i.kind == Kind::Raw && !crate::embed::holds(&i.ext);
        photos.iter().filter(raw).map(|i| stem(&i.fold).to_owned()).collect()
    };
    out.items = photos
        .into_iter()
        .map(|mut i| {
            if !crate::embed::holds(&i.ext) && (i.kind == Kind::Raw || !taken.contains(stem(&i.fold))) {
                i.side = sides.get(stem(&i.fold)).cloned();
            }
            // A JPG edited later has a different time and the preview from the RAW would show its old look.
            if i.kind == Kind::Image && matches!(i.ext.as_str(), "jpg" | "jpeg") {
                i.twin = raws.get(stem(&i.fold)).filter(|r| r.modified.abs_diff(i.modified) <= 5).cloned();
            }
            Arc::new(i)
        })
        .collect();
    out.folders.sort_by(|a, b| natural(&a.fold, &b.fold));
    out
}

fn memory_file(path: &Path) -> Option<PathBuf> {
    Some(disk::cache_dir()?.join(format!("{:016x}.listing", hash(&[path.as_os_str().as_encoded_bytes()]))))
}

/// Saves a network folder's contents so it shows at once next time, even while the NAS disks wake up.
fn remember(path: &Path, entries: &[Entry]) {
    let (Some(f), Some(p)) = (memory_file(path), path.to_str()) else { return };
    let mut t = format!("{p}\n");
    for e in entries.iter().filter(|e| !e.name.contains('\n')) {
        let d = e.dir as u8;
        t += &format!("{d}\t{}\t{}\t{}\t{}\t{}\n", e.size, e.created, e.modified, e.added, e.name);
    }
    disk::write_safely(&f, |tmp| std::fs::write(tmp, &t).is_ok());
}

/// The last seen contents of a network folder.
fn remembered(path: &Path) -> Option<Listing> {
    Some(build(path, recall(&std::fs::read_to_string(memory_file(path)?).ok()?, path)?, true))
}

fn recall(text: &str, path: &Path) -> Option<Vec<Entry>> {
    let mut lines = text.lines();
    if Path::new(lines.next()?) != path {
        return None;
    }
    let line = |l: &str| {
        let mut p = l.splitn(6, '\t');
        Some(Entry {
            dir: p.next()? == "1",
            size: p.next()?.parse().ok()?,
            created: p.next()?.parse().ok()?,
            modified: p.next()?.parse().ok()?,
            added: p.next()?.parse().ok()?,
            name: p.next()?.to_owned(),
        })
    };
    Some(lines.filter_map(line).collect())
}

/// A comparison that puts "photo 2" before "photo 10".
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let run = |s: &[u8], mut p: usize| {
                while p < s.len() && s[p] == b'0' {
                    p += 1;
                }
                let from = p;
                while p < s.len() && s[p].is_ascii_digit() {
                    p += 1;
                }
                (from, p)
            };
            let (a0, a1) = run(a, i);
            let (b0, b1) = run(b, j);
            let o = (a1 - a0).cmp(&(b1 - b0)).then_with(|| a[a0..a1].cmp(&b[b0..b1]));
            if o.is_ne() {
                return o;
            }
            (i, j) = (a1, b1);
        } else {
            if a[i] != b[j] {
                return a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

// ---------------------------------------------------------------- threads

pub enum Msg {
    /// Start of a new listing: `ok` is false if the folder cannot be read.
    Folder { ticket: u64, listing: Listing, ok: bool, done: bool, append: bool },
    Children { path: PathBuf, folders: Vec<Folder> },
    Volumes(Vec<Folder>),
}

enum Ask {
    Open { ticket: u64, path: PathBuf, deep: bool },
}

pub struct Scanner {
    ask: Sender<Ask>,
    tree: Sender<PathBuf>,
    ticket: Arc<AtomicU64>,
    /// When the program was last used; unless it is in use, the NAS is not woken.
    used: Arc<AtomicU64>,
    pub inbox: Receiver<Msg>,
}

impl Scanner {
    pub fn new(wake: impl Fn() + Send + Clone + 'static) -> Self {
        let (ask, asks) = channel();
        let (tree, trees) = channel();
        let (tx, inbox) = channel();
        let ticket = Arc::new(AtomicU64::new(0));
        let used = Arc::new(AtomicU64::new(now()));
        let (t2, w2, tx2, u2) = (ticket.clone(), wake.clone(), tx.clone(), used.clone());
        std::thread::spawn(move || folder_loop(asks, tx2, t2, u2, w2));
        std::thread::spawn(move || tree_loop(trees, tx, wake));
        Self { ask, tree, ticket, used, inbox }
    }

    pub fn in_use(&self) {
        self.used.store(now(), Ordering::Relaxed);
    }

    pub fn open(&self, path: &Path, deep: bool) -> u64 {
        let ticket = self.ticket.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.ask.send(Ask::Open { ticket, path: path.to_owned(), deep });
        ticket
    }

    pub fn children(&self, path: &Path) {
        let _ = self.tree.send(path.to_owned());
    }
}

fn now() -> u64 {
    seconds(Ok(SystemTime::now())) as u64
}

/// A network folder is checked less often, and not at all when the program is not in use:
/// otherwise the NAS disks would never go to sleep.
const REMOTE_CHECK: Duration = Duration::from_secs(10);
const REMOTE_QUIET: u64 = 120;

struct Watched {
    path: PathBuf,
    ticket: u64,
    seen: Option<SystemTime>,
    remote: bool,
    checked: std::time::Instant,
}

fn folder_loop(
    asks: Receiver<Ask>,
    tx: Sender<Msg>,
    latest: Arc<AtomicU64>,
    used: Arc<AtomicU64>,
    wake: impl Fn(),
) {
    let mut watched: Option<Watched> = None;
    let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    loop {
        match asks.recv_timeout(Duration::from_secs(1)) {
            Ok(Ask::Open { ticket, path, deep }) => {
                if latest.load(Ordering::SeqCst) != ticket {
                    continue;
                }
                watched = None;
                let known = if deep { None } else { remembered(&path) };
                let was_remote = known.is_some();
                if let Some(l) = &known {
                    let listing = l.clone();
                    let _ = tx.send(Msg::Folder { ticket, listing, ok: true, done: false, append: false });
                    wake();
                }
                let before = stamp(&path);
                let first = list(&path);
                let ok = first.is_some();
                // Disconnected NAS: the last seen contents stay, with the saved previews.
                let first = first.or(known).unwrap_or_default();
                let mut todo: Vec<(PathBuf, u32)> = Vec::new();
                if deep {
                    todo.extend(first.folders.iter().rev().map(|f| (f.path.clone(), 1)));
                } else {
                    let remote = was_remote || disk::is_remote(&path);
                    let checked = std::time::Instant::now();
                    watched = Some(Watched { path, ticket, seen: before, remote, checked });
                }
                let done = todo.is_empty();
                let _ = tx.send(Msg::Folder { ticket, listing: first, ok, done, append: false });
                wake();
                deep_scan(todo, ticket, &tx, &latest, &wake);
            }
            Err(RecvTimeoutError::Timeout) => {
                // New or deleted photos show up in the open folder by themselves.
                if let Some(w) = &mut watched {
                    let idle = now().saturating_sub(used.load(Ordering::Relaxed));
                    if w.remote && (w.checked.elapsed() < REMOTE_CHECK || idle > REMOTE_QUIET) {
                        continue;
                    }
                    w.checked = std::time::Instant::now();
                    let stamp = stamp(&w.path);
                    if stamp != w.seen {
                        w.seen = stamp;
                        let l = list(&w.path);
                        let ok = l.is_some();
                        let _ = tx.send(Msg::Folder {
                            ticket: w.ticket,
                            listing: l.or_else(|| remembered(&w.path)).unwrap_or_default(),
                            ok,
                            done: true,
                            append: false,
                        });
                        wake();
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn deep_scan(
    mut todo: Vec<(PathBuf, u32)>,
    ticket: u64,
    tx: &Sender<Msg>,
    latest: &AtomicU64,
    wake: &impl Fn(),
) {
    let mut batch = Listing::default();
    let mut sent = std::time::Instant::now();
    while let Some((dir, depth)) = todo.pop() {
        if latest.load(Ordering::SeqCst) != ticket {
            return;
        }
        if let Some(l) = list(&dir) {
            batch.items.extend(l.items);
            // Links can form a cycle, hence the limited depth.
            if depth < 12 {
                todo.extend(l.folders.into_iter().rev().map(|f| (f.path, depth + 1)));
            }
        }
        let done = todo.is_empty();
        if done || sent.elapsed() > Duration::from_millis(150) {
            let listing = std::mem::take(&mut batch);
            let _ = tx.send(Msg::Folder { ticket, listing, ok: true, done, append: true });
            wake();
            sent = std::time::Instant::now();
        }
    }
}

fn volumes() -> Vec<Folder> {
    let mut v: Vec<Folder> = std::fs::read_dir("/Volumes")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = display_name(&e.file_name().into_string().ok()?);
            // The system disk is here only as a link to "/".
            let path = if e.file_type().ok()?.is_symlink() { "/".into() } else { e.path() };
            (!name.starts_with('.')).then(|| Folder { fold: fold(&name), name, path })
        })
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

fn tree_loop(asks: Receiver<PathBuf>, tx: Sender<Msg>, wake: impl Fn()) {
    let mut last: Vec<PathBuf> = Vec::new();
    loop {
        let v = volumes();
        let paths: Vec<_> = v.iter().map(|f| f.path.clone()).collect();
        if paths != last {
            last = paths;
            let _ = tx.send(Msg::Volumes(v));
            wake();
        }
        match asks.recv_timeout(Duration::from_secs(2)) {
            Ok(path) => {
                if let Some(l) = remembered(&path) {
                    let _ = tx.send(Msg::Children { path: path.clone(), folders: l.folders });
                    wake();
                }
                let now = list(&path).or_else(|| remembered(&path));
                let folders = now.unwrap_or_default().folders;
                let _ = tx.send(Msg::Children { path, folders });
                wake();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;

    #[test]
    fn natural_order() {
        assert_eq!(natural("photo 2", "photo 10"), Less);
        assert_eq!(natural("dsc0010", "dsc0009"), Greater);
        assert_eq!(natural("a", "a1"), Less);
        assert_eq!(natural("x1", "x1"), Equal);
    }

    #[test]
    fn remembered_listing_survives() {
        let t = "/n/f\n1\t0\t1\t2\t3\tsub\n0\t9\t1\t2\t3\ta b\tc.ARW\nbad\n";
        let l = build(Path::new("/n/f"), recall(t, Path::new("/n/f")).unwrap(), true);
        assert_eq!((l.folders.len(), l.items.len()), (1, 1));
        assert_eq!((l.items[0].name.as_str(), l.items[0].size), ("a b\tc.ARW", 9));
        assert!(recall(t, Path::new("/other")).is_none());
    }

    #[test]
    fn settings_file_finds_its_photo() {
        let line = |n: &str| format!("0\t9\t1\t2\t3\t{n}\n");
        let names = ["A1.ARW", "A1.jpg", "a1.XMP", "b.heic", "b.xmp", "c.heic", "c.raf", "c.xmp", "d.dng", "d.xmp"];
        let t = format!("/f\n{}", names.map(line).concat());
        let l = build(Path::new("/f"), recall(&t, Path::new("/f")).unwrap(), false);
        let with: Vec<_> = l.items.iter().filter(|i| i.side.is_some()).map(|i| i.name.as_str()).collect();
        assert_eq!((l.items.len(), with), (6, vec!["A1.ARW", "b.heic", "c.raf"]));
    }

    #[test]
    fn folding() {
        assert_eq!(fold("Západ SLNKA"), "zapad slnka");
        assert_eq!(fold("za\u{301}pad"), "zapad");
    }

    #[test]
    fn bulk_matches_plain_listing() {
        let dir = std::env::temp_dir().join(format!("blesk-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for i in 0..300 {
            std::fs::write(dir.join(format!("photo {i}.jpg")), vec![0; i]).unwrap();
        }
        std::fs::write(dir.join("text.txt"), "x").unwrap();
        let key = |mut v: Vec<Entry>| {
            v.sort_by(|a, b| a.name.cmp(&b.name));
            v.into_iter().map(|e| (e.name, e.dir, if e.dir { 0 } else { e.size }, e.modified)).collect::<Vec<_>>()
        };
        let (a, b) = (key(bulk(&dir).unwrap()), key(plain(&dir).unwrap()));
        let l = list(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(a.len(), 302);
        assert_eq!(a, b);
        assert_eq!((l.folders.len(), l.items.len()), (1, 300));
    }
}
