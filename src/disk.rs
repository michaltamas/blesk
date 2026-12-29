//! Reading files with slow network disks (NAS) in mind.
//!
//! As little as possible is read from the network, and only by a few threads at once: an older NAS has
//! spinning disks and a weak processor, too many parallel reads slow it down. Everything read once is
//! saved in the computer, so opening a folder again no longer needs the network.

use crate::decode::Meta;
use crate::raw::Bytes;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How many thumbnails are read from the network at once.
const SLOTS: usize = 6;
/// How many when preparing ahead, while nothing is being waited for.
const QUIET_SLOTS: usize = 3;
/// First read of a file; with most RAW formats it already contains the whole preview.
pub const HEAD: usize = 512 << 10;
/// The preview in RAF (Fuji) is about 0.8 MB; one longer read is faster than two.
pub const HEAD_RAF: usize = 1200 << 10;
/// Further reads of the same file are only small pieces.
const NEXT: usize = 64 << 10;
/// Less is enough for the date and dimensions.
pub const HEAD_META: usize = 256 << 10;
const CHUNK: usize = 2 << 20;
/// How many pieces of one whole photo are read at once.
const AT_ONCE: usize = 4;
/// Whole files from the network kept in memory for zooming and going back.
const MEMORY: usize = 500 << 20;

/// Name of the app's folder and the name it had in the first versions.
const FOLDER: &str = "Blesk";
const OLD_FOLDER: &str = "blesk-fotiek";

/// Thumbnails, folder listings and everything else that can be made again.
pub fn cache_dir() -> Option<PathBuf> {
    folder("Library/Caches")
}

/// Settings and ratings; unlike thumbnails they can't be made again.
pub fn support_dir() -> Option<PathBuf> {
    folder("Library/Application Support")
}

fn folder(place: &str) -> Option<PathBuf> {
    let dir = if cfg!(test) {
        // Tests must not touch the real ratings and thumbnails.
        std::env::temp_dir().join("blesk-tests").join(place)
    } else {
        let base = PathBuf::from(std::env::var_os("HOME")?).join(place);
        let (new, old) = (base.join(FOLDER), base.join(OLD_FOLDER));
        if !new.is_dir() && old.is_dir() { old } else { new }
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Once moves the data of the first versions to the present names, ratings included.
/// Whatever can't be moved stays where it is and is used from there.
pub fn adopt_old_data() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return };
    for place in ["Library/Caches", "Library/Application Support"] {
        adopt(&home.join(place));
    }
}

fn adopt(base: &Path) {
    const NAMES: [(&str, &str); 4] = [
        ("hodnotenia.txt", "ratings.txt"),
        ("nastavenia.txt", "settings.txt"),
        ("snimace.txt", "sensors.txt"),
        ("udaje2.txt", META_FILE),
    ];
    const ENDINGS: [(&str, &str); 3] = [("nahlad", "preview"), ("zoznam", "listing"), ("vypln", "fill")];
    let (new, old) = (base.join(FOLDER), base.join(OLD_FOLDER));
    if new.exists() {
        return;
    }
    let Ok(list) = std::fs::read_dir(&old) else { return };
    // The whole list first: renaming while reading a folder could skip some files.
    for from in list.flatten().map(|e| e.path()).collect::<Vec<_>>() {
        let name = NAMES.iter().find(|n| from.ends_with(n.0)).map(|n| n.1.into());
        let ending = || {
            let e = from.extension()?;
            Some(from.with_extension(ENDINGS.iter().find(|n| e == n.0)?.1))
        };
        if let Some(to) = name.map(|n: PathBuf| old.join(n)).or_else(ending)
            && !to.exists()
        {
            let _ = std::fs::rename(&from, to);
        }
    }
    let _ = std::fs::rename(old, new);
}

/// Is the folder on a network disk?
pub fn is_remote(path: &Path) -> bool {
    if SIMULATE.load(Ordering::Relaxed) {
        return true;
    }
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut s = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: the path ends with zero and the structure is large enough; it is read only after success.
    unsafe {
        libc::statfs(c.as_ptr(), s.as_mut_ptr()) == 0
            && s.assume_init().f_flags & libc::MNT_LOCAL as u32 == 0
    }
}

/// Is the folder at hand? For disks only the list of mounted volumes is asked,
/// so that the start of the app does not wait for a sleeping NAS.
pub fn at_hand(path: &Path) -> bool {
    let mut parts = path.strip_prefix("/Volumes").into_iter().flat_map(Path::components);
    match parts.next() {
        Some(v) => std::fs::read_dir("/Volumes")
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name() == v.as_os_str()),
        None => path.is_dir(),
    }
}

// ---------------------------------------------------------------- measuring

/// Only for `--bench … --nas`: imitates a slow disk behind the network.
pub static SIMULATE: AtomicBool = AtomicBool::new(false);
pub static READS: AtomicUsize = AtomicUsize::new(0);
pub static READ_BYTES: AtomicU64 = AtomicU64::new(0);

fn read_at(f: &File, buf: &mut [u8], off: u64) -> Option<()> {
    READS.fetch_add(1, Ordering::Relaxed);
    READ_BYTES.fetch_add(buf.len() as u64, Ordering::Relaxed);
    if SIMULATE.load(Ordering::Relaxed) {
        // A single disk: head movement 12 ms and transfer 80 MB/s, requests go one after another.
        static ARM: Mutex<()> = Mutex::new(());
        let _one = ARM.lock();
        std::thread::sleep(Duration::from_micros(12_000 + buf.len() as u64 / 80));
    }
    f.read_exact_at(buf, off).ok()
}

// ---------------------------------------------------------------- part of a file

/// Reads only the needed pieces of a file.
pub struct Reader {
    file: File,
    size: usize,
    step: usize,
    parts: RefCell<Vec<(usize, Vec<u8>)>>,
}

impl Reader {
    pub fn open(path: &Path, step: usize) -> Option<Self> {
        let file = File::open(path).ok()?;
        let size = file.metadata().ok()?.len() as usize;
        Some(Self { file, size, step, parts: RefCell::default() })
    }

    /// Bytes from the part already read or directly from the file.
    pub fn take(&self, off: usize, n: usize) -> Option<Vec<u8>> {
        let end = off.checked_add(n)?;
        if end > self.size {
            return None;
        }
        let copy = |(from, d): &(usize, Vec<u8>)| {
            (off >= *from && end <= from + d.len()).then(|| d[off - from..end - from].to_vec())
        };
        if let Some(v) = self.parts.borrow().iter().find_map(copy) {
            return Some(v);
        }
        let mut parts = self.parts.borrow_mut();
        // We may already have the beginning, then only the rest is read.
        if let Some((from, d)) = parts.iter_mut().find(|(from, d)| off >= *from && off < from + d.len()) {
            let had = *from + d.len();
            let more = (end - had).max(NEXT).min(self.size - had);
            let mut buf = vec![0; more];
            read_at(&self.file, &mut buf, had as u64)?;
            d.extend(buf);
            return Some(d[off - *from..end - *from].to_vec());
        }
        let step = if parts.is_empty() { self.step } else { NEXT };
        let mut buf = vec![0; n.max(step).min(self.size - off)];
        read_at(&self.file, &mut buf, off as u64)?;
        let out = buf[..n].to_vec();
        parts.push((off, buf));
        Some(out)
    }
}

impl Bytes for Reader {
    fn size(&self) -> usize {
        self.size
    }
    fn get(&self, off: usize, n: usize) -> Option<Cow<'_, [u8]>> {
        self.take(off, n).map(Cow::Owned)
    }
}

// ---------------------------------------------------------------- whole file

type Whole = Arc<Mutex<Option<Arc<Vec<u8>>>>>;

static KEPT: Mutex<Vec<(u64, Whole)>> = Mutex::new(Vec::new());

/// A photo just written does not have to be read back from the network.
pub fn keep(id: u64, data: Vec<u8>) {
    if let Ok(mut k) = KEPT.lock() {
        k.push((id, Arc::new(Mutex::new(Some(Arc::new(data))))));
    }
}

/// A whole file from the network. `go` is checked every 2 MB so that a skipped photo is not read to the end.
pub fn whole(id: u64, path: &Path, go: &dyn Fn() -> bool) -> Option<Arc<Vec<u8>>> {
    let slot = {
        let mut k = KEPT.lock().ok()?;
        let at = k.iter().position(|(i, _)| *i == id);
        let e = at.map(|p| k.remove(p)).unwrap_or_else(|| (id, Whole::default()));
        let slot = e.1.clone();
        k.push(e);
        // Frees the oldest; leaves those being read (locked) alone.
        let size = |w: &Whole| w.try_lock().map_or(0, |b| b.as_ref().map_or(0, |b| b.len()));
        let mut sum: usize = k.iter().map(|(_, w)| size(w)).sum();
        while sum > MEMORY && k.len() > 1 {
            sum -= size(&k[0].1);
            k.remove(0);
        }
        slot
    };
    // Whoever comes second waits for the first and does not read the same thing again.
    let mut slot = slot.lock().ok()?;
    if let Some(b) = &*slot {
        return Some(b.clone());
    }
    let f = File::open(path).ok()?;
    let size = f.metadata().ok()?.len() as usize;
    let mut buf = vec![0; size];
    fill(&mut buf, go, |part, off| read_at(&f, part, off))?;
    let b = Arc::new(buf);
    *slot = Some(b.clone());
    Some(b)
}

/// Fills a whole file with several reads at once: a single one waits for the network's answer
/// after every piece and its speed stays unused.
fn fill(buf: &mut [u8], go: &dyn Fn() -> bool, read: impl Fn(&mut [u8], u64) -> Option<()> + Sync) -> Option<()> {
    let threads = AT_ONCE.min(buf.len().div_ceil(CHUNK));
    let parts = Mutex::new(buf.chunks_mut(CHUNK).enumerate());
    let stop = AtomicBool::new(false);
    let step = || {
        let Some((n, part)) = parts.lock().ok().and_then(|mut p| p.next()) else { return false };
        if read(part, (n * CHUNK) as u64).is_none() {
            stop.store(true, Ordering::Relaxed);
        }
        !stop.load(Ordering::Relaxed)
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            s.spawn(|| while !stop.load(Ordering::Relaxed) && step() {});
        }
        loop {
            if !go() {
                stop.store(true, Ordering::Relaxed);
            }
            if stop.load(Ordering::Relaxed) || !step() {
                break;
            }
        }
    });
    (!stop.into_inner()).then_some(())
}

// ---------------------------------------------------------------- queue on the network

/// Reads in progress and waiting urgent requests.
static USED: Mutex<(usize, usize)> = Mutex::new((0, 0));
static BELL: Condvar = Condvar::new();
static FRONT: AtomicUsize = AtomicUsize::new(0);

/// Reading from the network in order of importance: the open photo, then what is on screen
/// (`urgent`), and only when none of that waits, preparing the rest of the folder.
pub fn in_turn<R>(remote: bool, urgent: bool, f: impl FnOnce() -> R) -> R {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            USED.lock().unwrap_or_else(|e| e.into_inner()).0 -= 1;
            BELL.notify_all();
        }
    }
    if !remote {
        return f();
    }
    let mut used = USED.lock().unwrap_or_else(|e| e.into_inner());
    used.1 += usize::from(urgent);
    while {
        let busy = FRONT.load(Ordering::Relaxed) > 0;
        let limit = match (urgent, busy) {
            (true, false) => SLOTS,
            (true, true) => 1,
            (false, false) if used.1 == 0 => QUIET_SLOTS,
            _ => 0,
        };
        used.0 >= limit
    } {
        // A timeout is enough instead of a signal at every end of reading a photo.
        used = BELL.wait_timeout(used, Duration::from_millis(30)).unwrap_or_else(|e| e.into_inner()).0;
    }
    used.0 += 1;
    used.1 -= usize::from(urgent);
    drop(used);
    let _leave = Leave;
    f()
}

/// While it lives, the open photo has priority on the network.
pub struct Front;

pub fn front() -> Front {
    FRONT.fetch_add(1, Ordering::Relaxed);
    Front
}

impl Drop for Front {
    fn drop(&mut self) {
        FRONT.fetch_sub(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- saved in the computer

/// Writes aside first, so that an interrupted write does not leave a damaged file.
pub fn write_safely(path: &Path, write: impl FnOnce(&Path) -> bool) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp{}-{n}", std::process::id()));
    if !(write(&tmp) && std::fs::rename(&tmp, path).is_ok()) {
        let _ = std::fs::remove_file(&tmp);
    }
}

// The first version stored preview sizes instead of photo sizes for RAF files, hence the new name.
const META_FILE: &str = "details.txt";
const META_LIMIT: u64 = 64 << 20;

/// Dates and dimensions of all photos the app has ever read.
pub fn load_meta() -> HashMap<u64, Meta> {
    let Some(f) = cache_dir().map(|d| d.join(META_FILE)) else { return HashMap::new() };
    if std::fs::metadata(&f).is_ok_and(|m| m.len() > META_LIMIT) {
        let _ = std::fs::remove_file(&f);
    }
    std::fs::read_to_string(f).map(|t| t.lines().filter_map(meta_line).collect()).unwrap_or_default()
}

fn meta_line(l: &str) -> Option<(u64, Meta)> {
    let mut p = l.split('\t');
    let id = u64::from_str_radix(p.next()?, 16).ok()?;
    let size = [p.next()?.parse().ok()?, p.next()?.parse().ok()?];
    let taken = p.next().filter(|t| !t.is_empty()).map(str::to_owned);
    // Lines of older versions end here; the rest is read when someone searches by it.
    let more = p.next().map(|camera| {
        let lens = p.next().unwrap_or_default().to_owned();
        let mut at = p.next().unwrap_or_default().split(' ').map(|v| v.parse::<f32>().ok());
        let place = at.next().flatten().zip(at.next().flatten()).map(|(a, b)| [a, b]);
        Arc::new(crate::raw::More { camera: camera.to_owned(), lens, place })
    });
    Some((id, Meta { taken, size, more }))
}

fn meta_text(id: u64, m: &Meta) -> String {
    let clean = |t: &str| t.replace(['\n', '\r', '\t'], " ");
    let taken = clean(m.taken.as_deref().unwrap_or_default());
    let more = m.more.as_ref().map_or_else(String::new, |x| {
        let place = x.place.map_or_else(String::new, |[a, b]| format!("{a} {b}"));
        format!("\t{}\t{}\t{place}", clean(&x.camera), clean(&x.lens))
    });
    format!("{id:016x}\t{}\t{}\t{taken}{more}\n", m.size[0], m.size[1])
}

pub fn save_meta(new: &[(u64, Meta)]) {
    let Some(f) = cache_dir().map(|d| d.join(META_FILE)) else { return };
    let text: String = new.iter().map(|(id, m)| meta_text(*id, m)).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_of_the_first_versions_moves_over() {
        let base = std::env::temp_dir().join(format!("blesk-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join(OLD_FOLDER);
        std::fs::create_dir_all(&old).unwrap();
        for n in ["hodnotenia.txt", "nastavenia.txt", "udaje2.txt", "ab-m.nahlad", "cd.zoznam", "ef.vypln", "12.jpg"] {
            std::fs::write(old.join(n), n).unwrap();
        }
        adopt(&base);
        let at = |n: &str| std::fs::read_to_string(base.join(FOLDER).join(n)).unwrap();
        assert_eq!(at("ratings.txt"), "hodnotenia.txt");
        assert_eq!((at("settings.txt"), at("details.txt")), ("nastavenia.txt".into(), "udaje2.txt".into()));
        assert_eq!((at("ab-m.preview"), at("cd.listing"), at("ef.fill")), ("ab-m.nahlad".into(), "cd.zoznam".into(), "ef.vypln".into()));
        assert_eq!(at("12.jpg"), "12.jpg");
        assert!(!old.exists());
        // Newer data is never replaced by older.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("hodnotenia.txt"), "late").unwrap();
        adopt(&base);
        assert_eq!(at("ratings.txt"), "hodnotenia.txt");
        assert!(old.join("hodnotenia.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn details_old_and_new() {
        let old = meta_line("00000000000000ff\t10\t20\t2024:05:01 12:33:10").unwrap();
        assert_eq!((old.0, old.1.size, old.1.more), (255, [10, 20], None));
        let more = crate::raw::More { camera: "X-T2".into(), lens: "XF 35".into(), place: Some([48.15, -17.1]) };
        let m = Meta { taken: None, size: [3, 4], more: Some(Arc::new(more)) };
        let line = meta_text(7, &m);
        assert_eq!(meta_line(line.trim_end_matches('\n')), Some((7, m)));
    }

    fn temp(name: &str, d: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("blesk-{}-{name}", std::process::id()));
        std::fs::write(&p, d).unwrap();
        p
    }

    #[test]
    fn whole_file_in_parallel() {
        let want: Vec<u8> = (0..CHUNK * 5 + 77).map(|i| (i / 1000) as u8).collect();
        let read = |part: &mut [u8], off: u64| {
            part.copy_from_slice(&want[off as usize..off as usize + part.len()]);
            Some(())
        };
        let mut buf = vec![0; want.len()];
        assert!(fill(&mut buf, &|| true, read).is_some());
        assert!(buf == want);
        // An interrupted or failed read must not hand out an incomplete photo.
        assert!(fill(&mut buf, &|| false, read).is_none());
        let broken = |_: &mut [u8], off: u64| (off as usize != CHUNK * 5).then_some(());
        assert!(fill(&mut buf, &|| true, broken).is_none());
        assert!(fill(&mut [], &|| true, read).is_some());
    }

    #[test]
    fn reader_returns_exact_ranges() {
        let d: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let p = temp("pieces", &d);
        let r = Reader::open(&p, 100).unwrap();
        for (o, n) in [(0, 4), (50, 50), (90, 30), (4990, 10), (1000, 3000), (0, 5000)] {
            assert_eq!(r.take(o, n).unwrap(), d[o..o + n]);
        }
        assert!(r.take(4990, 11).is_none());
        assert!(r.take(usize::MAX, 2).is_none());
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn whole_file_can_be_abandoned() {
        let d = vec![7u8; CHUNK * 2 + 5];
        let p = temp("whole", &d);
        assert!(whole(1, &p, &|| false).is_none());
        assert_eq!(*whole(1, &p, &|| true).unwrap(), d);
        std::fs::remove_file(&p).unwrap();
        // The second time already from memory.
        assert!(whole(1, &p, &|| false).is_some());
        assert!(whole(2, &p, &|| true).is_none());
    }

    #[test]
    fn meta_lines() {
        let m = meta_line("00000000000000ff\t30\t20\t2024:01:02 03:04:05").unwrap();
        assert_eq!((m.0, m.1.size), (255, [30, 20]));
        assert_eq!(meta_line("0a\t0\t0\t").unwrap().1.taken, None);
        assert!(meta_line("damaged").is_none());
    }

    #[test]
    fn home_is_local() {
        assert!(!is_remote(&std::env::temp_dir()));
        assert!(at_hand(&std::env::temp_dir()));
        assert!(!at_hand(Path::new("/Volumes/no-such-disk/photos")));
    }
}
