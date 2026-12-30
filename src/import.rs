//! Import from a memory card: photos are copied into folders by date, at the same time to a second place
//! as a backup. Every copy is read back and compared. Nothing is ever overwritten and the card is only read.

use crate::app::App;
use crate::kit::{self, ACCENT, WEAK};
use crate::lang::{self, mark, tr, trf};
use crate::scan::{self, hash};
use crate::{decode, disk};
use eframe::egui;
use std::collections::{BTreeMap, HashSet};
use std::ffi::CString;
use std::fs::{File, FileTimes};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::macos::fs::FileTimesExt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Cameras also record video and voice notes. Blesk does not show them, but whoever empties the card after
/// the import must not lose them.
const ALONG: &[&str] = &["mp4", "mov", "m4v", "avi", "mts", "m2ts", "mxf", "crm", "braw", "insv", "360", "lrv", "wav"];
/// Small pictures that cameras make for their own menu.
const NOT_PHOTOS: &[&str] = &["THMBNL", "THUMBNAIL"];
const CHUNK: usize = 4 << 20;
/// One reads from the card while the other checks what is written; more would only make the card slower.
const WORKERS: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Layout {
    #[default]
    YearDay,
    Day,
    YearMonthDay,
    One,
}

impl Layout {
    pub const ALL: [(Layout, &'static str, &'static str); 4] = [
        (Layout::YearDay, "year-day", mark("Year / day")),
        (Layout::Day, "day", mark("Day")),
        (Layout::YearMonthDay, "year-month-day", mark("Year / month / day")),
        (Layout::One, "one", mark("Everything in one folder")),
    ];

    pub fn code(self) -> &'static str {
        Self::ALL.iter().find(|l| l.0 == self).map_or("", |l| l.1)
    }

    pub fn from_code(s: &str) -> Self {
        Self::ALL.iter().find(|l| l.1 == s).map_or_else(Self::default, |l| l.0)
    }

    /// Folder for a day; the name of the shoot goes to its last part.
    fn folder(self, [y, m, d]: [u32; 3], name: &str) -> PathBuf {
        let day = format!("{y:04}-{m:02}-{d:02}");
        let named = |s: &str| if name.is_empty() { s.to_owned() } else { format!("{s} {name}") };
        match self {
            Self::YearDay => Path::new(&format!("{y:04}")).join(named(&day)),
            Self::Day => named(&day).into(),
            Self::YearMonthDay => Path::new(&format!("{y:04}")).join(format!("{m:02}")).join(named(&format!("{d:02}"))),
            Self::One => name.into(),
        }
    }
}

#[derive(Clone)]
pub struct Plan {
    pub from: PathBuf,
    pub to: PathBuf,
    pub backup: Option<PathBuf>,
    pub layout: Layout,
    pub name: String,
    /// Leave out what has already been imported once, even if it is no longer in its place.
    pub only_new: bool,
}

#[derive(Default)]
pub struct Progress {
    total: AtomicU64,
    done: AtomicU64,
    pub stop: AtomicBool,
}

impl Progress {
    pub fn share(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 { 0.0 } else { (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.0) as f32 }
    }

    fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

#[derive(Default, Debug)]
pub struct Report {
    pub copied: usize,
    /// Already imported before.
    pub skipped: usize,
    /// Name of the file and what happened.
    pub failed: Vec<(String, String)>,
    /// Files of other kinds that stayed only on the card.
    pub other: usize,
    pub backup: bool,
    pub stopped: bool,
    /// Where the newest photos are.
    pub folder: Option<PathBuf>,
    pub from: PathBuf,
}

impl Report {
    /// Is everything from the card safely copied?
    pub fn whole(&self) -> bool {
        self.failed.is_empty() && !self.stopped
    }
}

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    name: String,
    size: u64,
    modified: i64,
}

impl Entry {
    /// The file regardless of where it lies; `kind` tells the main copy from the backup.
    fn mark(&self, kind: usize) -> u64 {
        let word: &[u8] = if kind == 0 { b"import" } else { b"import-backup" };
        hash(&[word, self.name.as_bytes(), &self.modified.to_le_bytes(), &self.size.to_le_bytes()])
    }
}

/// Files from one press of the shutter: RAW, JPG and settings. They stay together under one name.
type Group = Vec<Entry>;

#[derive(Default, Debug)]
pub struct Survey {
    groups: Vec<Group>,
    pub photos: usize,
    pub videos: usize,
    pub other: usize,
    pub bytes: u64,
}

fn unreadable() -> String {
    tr("The card can't be read.").to_owned()
}

/// What is on the card. A folder that cannot be read is an error, otherwise photos would be left behind unnoticed.
pub fn survey(from: &Path) -> Result<Survey, String> {
    let mut out = Survey::default();
    let mut groups: BTreeMap<(PathBuf, String), Group> = BTreeMap::new();
    let mut todo = vec![from.to_owned()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(&dir).map_err(|_| unreadable())? {
            let e = e.map_err(|_| unreadable())?;
            let name = e.file_name().to_string_lossy().into_owned();
            let kind = e.file_type().map_err(|_| unreadable())?;
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if !NOT_PHOTOS.iter().any(|n| name.eq_ignore_ascii_case(n)) {
                    todo.push(e.path());
                }
                continue;
            }
            let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
            let ext = ext.to_ascii_lowercase();
            let photo = matches!(decode::kind_of(&ext), Some(decode::Kind::Image | decode::Kind::Raw));
            let video = ALONG.contains(&ext.as_str());
            if !(photo || video || ext == "xmp") {
                out.other += 1;
                continue;
            }
            out.photos += usize::from(photo);
            out.videos += usize::from(video);
            let m = e.metadata().map_err(|_| unreadable())?;
            out.bytes += m.len();
            let modified = scan::seconds(m.modified());
            let key = (dir.clone(), stem.to_lowercase());
            groups.entry(key).or_default().push(Entry { path: e.path(), size: m.len(), modified, name });
        }
    }
    out.groups = groups.into_values().collect();
    Ok(out)
}

/// The day the photo was taken, by the camera; otherwise when the file was made.
fn day(g: &Group) -> [u32; 3] {
    let taken = g.iter().find_map(|e| {
        let i = scan::make_item(e.path.clone(), e.size, e.modified, e.modified, e.modified, false)?;
        let t = std::panic::catch_unwind(|| decode::meta(&i)).ok()??.taken?;
        let n: Vec<u32> = t.split([':', ' ']).take(3).filter_map(|x| x.parse().ok()).collect();
        <[u32; 3]>::try_from(n).ok().filter(|[y, m, d]| *y > 1980 && (1..=12).contains(m) && (1..=31).contains(d))
    });
    taken.unwrap_or_else(|| {
        let t = g.iter().map(|e| e.modified).min().unwrap_or(0);
        kit::local_time(t).map_or([1980, 1, 1], |[y, m, d, ..]| [y, m, d])
    })
}

/// Name of the shoot as a part of a folder name.
fn clean(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if matches!(c, '/' | ':' | '\0') { '-' } else { c }).collect();
    s.trim_start_matches('.').to_owned()
}

// ---------------------------------------------------------------- one file

/// Checksum against damage on the way. Always fed with whole chunks, so that it does not depend on reading.
#[derive(Clone, Copy, PartialEq)]
struct Sum(u64);

impl Sum {
    fn add(&mut self, d: &[u8]) {
        let (words, rest) = d.as_chunks::<8>();
        for w in words {
            self.0 = (self.0 ^ u64::from_le_bytes(*w)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
        }
        for b in rest {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
        }
    }
}

/// Fills the whole buffer unless the file ends.
fn fill(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn stopped() -> Error {
    Error::new(ErrorKind::Interrupted, "stopped")
}

fn sum_of(path: &Path, p: &Progress) -> std::io::Result<(Sum, u64)> {
    use std::os::fd::AsRawFd;
    let mut f = File::open(path)?;
    // From the disk, not from memory: memory would only confirm what was just sent.
    // SAFETY: the descriptor is open, this call only changes how it reads.
    unsafe { libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1) };
    let (mut s, mut len, mut buf) = (Sum(1), 0, vec![0; CHUNK]);
    loop {
        if p.stopped() {
            return Err(stopped());
        }
        let n = fill(&mut f, &mut buf)?;
        if n == 0 {
            return Ok((s, len));
        }
        s.add(&buf[..n]);
        len += n as u64;
    }
}

fn same(a: &Path, b: &Path, p: &Progress) -> std::io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    Ok(sum_of(a, p)? == sum_of(b, p)?)
}

/// Gives the file its final name; a file that is already there wins.
fn place(tmp: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| Error::from(ErrorKind::InvalidInput));
    let (a, b) = (c(tmp)?, c(to)?);
    // SAFETY: both paths end with zero.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let e = Error::last_os_error();
    // Some disks (exFAT, NAS) do not know the exclusive rename.
    if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS)) {
        if to.symlink_metadata().is_ok() {
            return Err(ErrorKind::AlreadyExists.into());
        }
        return std::fs::rename(tmp, to);
    }
    Err(e)
}

/// Pushes the data onto the disk; not every network disk can confirm it.
fn settle(f: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    if f.sync_all().is_ok() {
        return Ok(());
    }
    // SAFETY: the descriptor is open.
    match unsafe { libc::fsync(f.as_raw_fd()) } {
        0 => Ok(()),
        _ => match Error::last_os_error() {
            e if e.raw_os_error() == Some(libc::ENOTSUP) => Ok(()),
            e => Err(e),
        },
    }
}

/// Copies one file to all places with a single reading of the card. An error of one place does not harm the others;
/// an error of the card concerns all.
fn copy(e: &Entry, to: &[PathBuf], p: &Progress) -> std::io::Result<Vec<std::io::Result<()>>> {
    static N: AtomicUsize = AtomicUsize::new(0);
    struct Out<'a> {
        tmp: PathBuf,
        to: &'a Path,
        file: std::io::Result<File>,
    }
    impl Drop for Out<'_> {
        fn drop(&mut self) {
            // After success the file has its final name and there is nothing here.
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
    let mut from = File::open(&e.path)?;
    let times = from.metadata()?;
    let mut outs: Vec<Out> = to
        .iter()
        .map(|to| {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let tmp = to.with_file_name(format!(".blesk-import-{}-{n}", std::process::id()));
            let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp);
            Out { tmp, to, file }
        })
        .collect();
    let (mut sum, mut len, mut buf) = (Sum(1), 0u64, vec![0; CHUNK]);
    loop {
        if p.stopped() {
            return Err(stopped());
        }
        let n = fill(&mut from, &mut buf)?;
        if n == 0 {
            break;
        }
        sum.add(&buf[..n]);
        len += n as u64;
        for o in &mut outs {
            if let Ok(f) = &mut o.file
                && let Err(e) = f.write_all(&buf[..n])
            {
                o.file = Err(e);
            }
        }
        p.add(n as u64);
    }
    if len != e.size {
        return Err(Error::other("the file on the card has a different size"));
    }
    let end = |o: &mut Out| {
        let f = std::mem::replace(&mut o.file, Err(ErrorKind::Other.into()))?;
        settle(&f)?;
        drop(f);
        if sum_of(&o.tmp, p)? != (sum, len) {
            return Err(Error::other("the copy differs"));
        }
        let mut t = FileTimes::new();
        if let Ok(m) = times.modified() {
            t = t.set_modified(m);
        }
        if let Ok(c) = times.created() {
            t = t.set_created(c);
        }
        // Dates are only a convenience, a disk that cannot keep them is no reason to lose the photo.
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&o.tmp) {
            let _ = f.set_times(t);
        }
        place(&o.tmp, o.to)
    };
    Ok(outs.iter_mut().map(end).collect())
}

fn reason(e: &Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => tr("the disk is full").to_owned(),
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => tr("this folder can't be written to").to_owned(),
        _ => tr("the copy couldn't be made or doesn't match the original").to_owned(),
    }
}

// ---------------------------------------------------------------- the whole card

fn free_space(path: &Path) -> Option<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: the path ends with zero and the structure is read only after success.
    unsafe {
        (libc::statfs(c.as_ptr(), s.as_mut_ptr()) == 0).then(|| {
            let s = s.assume_init();
            s.f_bavail * u64::from(s.f_bsize)
        })
    }
}

fn real(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// Reasons not to start at all.
fn refuse(plan: &Plan) -> Option<String> {
    let Some(from) = real(&plan.from) else { return Some(unreadable()) };
    let places: Vec<_> = [Some(&plan.to), plan.backup.as_ref()].into_iter().flatten().map(|p| real(p)).collect();
    if places.contains(&None) {
        return Some(tr("The chosen folder isn't available. Is the disk connected?").to_owned());
    }
    if places.iter().flatten().any(|p| p.starts_with(&from)) {
        return Some(tr("Photos can't be imported back to the card.").to_owned());
    }
    if let [Some(a), Some(b)] = &places[..]
        && a == b
    {
        return Some(tr("The backup must go to a different folder.").to_owned());
    }
    None
}

struct Work<'a> {
    plan: &'a Plan,
    places: Vec<&'a Path>,
    known: &'a HashSet<u64>,
    p: &'a Progress,
    /// Names already given out, so that two photos of the same name do not meet.
    taken: Mutex<HashSet<PathBuf>>,
    report: Mutex<Report>,
    learned: &'a (dyn Fn(&[u64]) + Sync),
}

impl Work<'_> {
    fn fail(&self, name: &str, why: String) {
        if let Ok(mut r) = self.report.lock() {
            r.failed.push((name.to_owned(), why));
        }
    }

    /// Finds a name under which the whole group fits in all places next to what is already there.
    fn name(&self, g: &Group, dir: &Path) -> std::io::Result<Vec<String>> {
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        'next: for n in 0..10_000 {
            let names: Vec<String> = g
                .iter()
                .map(|e| match (n, e.name.rsplit_once('.')) {
                    (0, _) | (_, None) => e.name.clone(),
                    (_, Some((stem, ext))) => format!("{stem}-{n}.{ext}"),
                })
                .collect();
            let keys: Vec<PathBuf> = names.iter().map(|n| dir.join(n.to_lowercase())).collect();
            if keys.iter().any(|k| taken.contains(k)) {
                continue;
            }
            for (e, name) in g.iter().zip(&names) {
                for place in &self.places {
                    let there = place.join(dir).join(name);
                    if there.symlink_metadata().is_ok() && !same(&e.path, &there, self.p)? {
                        continue 'next;
                    }
                }
            }
            taken.extend(keys);
            return Ok(names);
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    fn group(&self, g: &Group) {
        let wanted = |e: &Entry| -> Vec<usize> {
            (0..self.places.len()).filter(|k| !(self.plan.only_new && self.known.contains(&e.mark(*k)))).collect()
        };
        let skip = |e: &Entry| {
            self.p.add(e.size * 2);
            if let Ok(mut r) = self.report.lock() {
                r.skipped += 1;
            }
        };
        if g.iter().all(|e| wanted(e).is_empty()) {
            g.iter().for_each(skip);
            return;
        }
        let dir = self.plan.layout.folder(day(g), &self.plan.name);
        let names = match self.name(g, &dir) {
            Ok(n) => n,
            Err(_) if self.p.stopped() => return,
            Err(e) => {
                g.iter().for_each(|x| self.fail(&x.name, reason(&e)));
                return;
            }
        };
        for (e, name) in g.iter().zip(&names) {
            if self.p.stopped() {
                return;
            }
            let want = wanted(e);
            if want.is_empty() {
                skip(e);
                continue;
            }
            // What is already in its place was compared with the card while choosing the name.
            let (there, missing): (Vec<usize>, Vec<usize>) =
                want.into_iter().partition(|k| self.places[*k].join(&dir).join(name).symlink_metadata().is_ok());
            (self.learned)(&there.iter().map(|k| e.mark(*k)).collect::<Vec<_>>());
            if missing.is_empty() {
                skip(e);
                continue;
            }
            let to: Vec<PathBuf> = missing.iter().map(|k| self.places[*k].join(&dir).join(name)).collect();
            for t in &to {
                let _ = t.parent().map(std::fs::create_dir_all);
            }
            let done = match copy(e, &to, self.p) {
                Ok(d) => d,
                Err(_) if self.p.stopped() => return,
                Err(_) => {
                    self.fail(&e.name, tr("the card can't be read").to_owned());
                    if !self.plan.from.is_dir() {
                        self.p.stop.store(true, Ordering::Relaxed);
                    }
                    continue;
                }
            };
            self.p.add(e.size);
            let good: Vec<u64> = missing.iter().zip(&done).filter(|(_, d)| d.is_ok()).map(|(k, _)| e.mark(*k)).collect();
            (self.learned)(&good);
            let bad = missing.iter().zip(&done).find_map(|(k, d)| Some((*k, d.as_ref().err()?)));
            match bad {
                None => {
                    if let Ok(mut r) = self.report.lock() {
                        r.copied += 1;
                        let folder = self.places[0].join(&dir);
                        // Folders are named by date, so the last one is the newest.
                        if r.folder.as_ref().is_none_or(|f| *f < folder) {
                            r.folder = Some(folder);
                        }
                    }
                }
                Some(_) if self.p.stopped() => return,
                Some((k, err)) => {
                    let why = reason(err);
                    self.fail(&e.name, if k == 0 { why } else { trf("backup: {}", &[&why]) });
                    if matches!(err.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) || !self.places[k].is_dir() {
                        self.p.stop.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

/// Copies the card. `known` is what was imported before, `learned` gets what has just been stored safely.
pub fn run(plan: &Plan, known: &HashSet<u64>, p: &Progress, learned: &(dyn Fn(&[u64]) + Sync)) -> Result<Report, String> {
    if let Some(why) = refuse(plan) {
        return Err(why);
    }
    let plan = Plan { name: clean(&plan.name), ..plan.clone() };
    let s = survey(&plan.from)?;
    let places: Vec<&Path> = [Some(&plan.to), plan.backup.as_ref()].into_iter().flatten().map(PathBuf::as_path).collect();
    for (k, place) in places.iter().enumerate() {
        let new = |e: &&Entry| !(plan.only_new && known.contains(&e.mark(k)));
        let need: u64 = s.groups.iter().flatten().filter(new).map(|e| e.size).sum();
        // A network disk may not know its free space and says zero.
        if let Some(free) = free_space(place).filter(|f| *f > 0 && *f < need) {
            return Err(trf("There isn't enough space in {}: {} needed, {} free.", &[&place.display(), &kit::bytes(need), &kit::bytes(free)]));
        }
    }
    p.total.store(s.bytes * 2, Ordering::Relaxed);
    let report = Report { other: s.other, backup: plan.backup.is_some(), from: plan.from.clone(), ..Report::default() };
    let w = Work { plan: &plan, places, known, p, taken: Mutex::default(), report: Mutex::new(report), learned };
    let at = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while !p.stopped()
                    && let Some(g) = s.groups.get(at.fetch_add(1, Ordering::Relaxed))
                {
                    w.group(g);
                }
            });
        }
    });
    let mut r = w.report.into_inner().unwrap_or_else(|e| e.into_inner());
    r.stopped = p.stopped();
    Ok(r)
}

// ---------------------------------------------------------------- memory of what was imported

fn memory() -> Option<PathBuf> {
    Some(disk::support_dir()?.join("imported.txt"))
}

fn recall() -> HashSet<u64> {
    let text = memory().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    text.lines().filter(|l| l.len() == 16).filter_map(|l| u64::from_str_radix(l, 16).ok()).collect()
}

fn memorize(marks: &[u64]) {
    let Some(f) = memory().filter(|_| !marks.is_empty()) else { return };
    let text: String = marks.iter().map(|m| format!("{m:016x}\n")).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

// ---------------------------------------------------------------- window

/// The window before the import.
pub struct Form {
    from: Option<PathBuf>,
    name: String,
    only_new: bool,
    /// What is on the chosen card; `None` while it is being read.
    found: Option<Result<Survey, String>>,
    error: Option<String>,
}

/// The running import.
pub struct Job {
    pub progress: Arc<Progress>,
    began: Instant,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Job {
    /// Stops at the nearest piece of data and waits until unfinished files are gone.
    pub fn end(mut self) {
        self.progress.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Memory cards among the connected disks: cameras always make the DCIM folder.
pub fn cards(volumes: &[scan::Folder]) -> Vec<PathBuf> {
    let card = |p: &&PathBuf| p.as_path() != Path::new("/") && !disk::is_remote(p) && p.join("DCIM").is_dir();
    volumes.iter().map(|v| &v.path).filter(card).cloned().collect()
}

pub fn short(p: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.and_then(|h| p.strip_prefix(h).ok().map(Path::to_owned)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

impl App {
    pub fn cards_changed(&mut self, now: Vec<PathBuf>) {
        if now.iter().any(|c| !self.cards.contains(c)) && self.job.is_none() {
            self.say(tr("A card is connected, ⌘I imports it"));
        }
        self.cards = now;
    }

    pub fn start_import(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || self.asking() {
            return;
        }
        let from = self.cards.first().cloned();
        self.form = Some(Form { from: from.clone(), name: String::new(), only_new: true, found: None, error: None });
        if let Some(f) = from {
            self.look_at_card(ctx, f);
        }
    }

    fn look_at_card(&mut self, ctx: &egui::Context, from: PathBuf) {
        if let Some(f) = &mut self.form {
            (f.from, f.found, f.error) = (Some(from.clone()), None, None);
        }
        self.in_background(ctx, move || {
            let s = survey(&from);
            crate::actions::Outcome::Surveyed(from, s)
        });
    }

    pub fn surveyed(&mut self, from: &Path, s: Result<Survey, String>) {
        if let Some(f) = self.form.as_mut().filter(|f| f.from.as_deref() == Some(from)) {
            f.found = Some(s);
        }
    }

    fn begin_import(&mut self, ctx: &egui::Context, plan: Plan) {
        let progress = Arc::new(Progress::default());
        let (p, tx, ctx) = (progress.clone(), self.outcomes.0.clone(), ctx.clone());
        let thread = std::thread::spawn(move || {
            let made = std::panic::catch_unwind(|| run(&plan, &recall(), &p, &memorize));
            let made = made.unwrap_or_else(|_| Err(tr("The import was interrupted by an error.").to_owned()));
            let _ = tx.send(crate::actions::Outcome::Imported(made));
            ctx.request_repaint();
        });
        self.job = Some(Job { progress, began: Instant::now(), thread: Some(thread) });
    }

    pub fn imported(&mut self, r: Result<Report, String>) {
        if let Some(mut j) = self.job.take()
            && let Some(t) = j.thread.take()
        {
            let _ = t.join();
        }
        self.imported = Some(r);
        if self.viewer.is_none() {
            self.rescan();
        }
    }

    /// The bar with progress in the status line.
    pub fn import_status(&mut self, ui: &mut egui::Ui) {
        let Some(j) = &self.job else { return };
        let share = j.progress.share();
        let spent = j.began.elapsed().as_secs_f32();
        let mut text = trf("Importing {}{}", &[&(share * 100.0).floor(), &lang::percent()]);
        if share > 0.03 && spent > 4.0 {
            let left = spent / share * (1.0 - share);
            text += "  ·  ";
            text += &if left < 90.0 { trf("{} s left", &[&left.ceil()]) } else { trf("{} min left", &[&(left / 60.0).ceil()]) };
        }
        ui.add(egui::ProgressBar::new(share).desired_width(120.0).desired_height(8.0).fill(ACCENT));
        ui.label(egui::RichText::new(text).size(12.0).color(ACCENT));
        if ui.add(egui::Button::new(egui::RichText::new(tr("Stop")).size(12.0)).small()).clicked() {
            j.progress.stop.store(true, Ordering::Relaxed);
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }

    pub fn import_windows(&mut self, ctx: &egui::Context) {
        self.import_form(ctx);
        self.import_report(ctx);
    }

    fn import_form(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.form.take() else { return };
        let (mut go, mut stop) = (false, false);
        let mut look = None;
        let modal = egui::Modal::new(egui::Id::unique("import")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(egui::RichText::new(tr("Import from a card")).size(15.0).strong());
            ui.add_space(8.0);
            let name = |p: &Path| p.file_name().map_or_else(|| short(p), |n| n.to_string_lossy().into_owned());
            egui::Grid::new("import-form").num_columns(2).spacing([14.0, 9.0]).show(ui, |ui| {
                ui.label(egui::RichText::new(tr("From")).color(WEAK));
                ui.horizontal(|ui| {
                    for c in &self.cards {
                        if ui.selectable_label(f.from.as_ref() == Some(c), name(c)).clicked() {
                            look = Some(c.clone());
                        }
                    }
                    if let Some(p) = f.from.as_ref().filter(|p| !self.cards.contains(p)) {
                        let _ = ui.selectable_label(true, name(p)).on_hover_text(short(p));
                    }
                    if ui.button(tr("Other folder…")).clicked() {
                        look = crate::mac::choose_folder(f.from.as_deref()).or(look.take());
                    }
                });
                ui.end_row();
                ui.label("");
                match &f.found {
                    _ if f.from.is_none() => ui.label(egui::RichText::new(tr("No card is connected.")).color(WEAK)),
                    None => ui.label(egui::RichText::new(tr("Looking at what is on the card…")).color(WEAK)),
                    Some(Err(t)) => ui.label(egui::RichText::new(t).color(kit::REJECTED)),
                    Some(Ok(s)) => {
                        let mut t = lang::count(s.photos, "photo|photos");
                        if s.videos > 0 {
                            t += ", ";
                            t += &lang::count(s.videos, "video or sound|videos and sounds");
                        }
                        ui.label(format!("{t}  ·  {}", kit::bytes(s.bytes)))
                    }
                };
                ui.end_row();

                ui.label(egui::RichText::new(tr("To")).color(WEAK));
                ui.horizontal(|ui| {
                    if ui.button(tr("Choose…")).clicked()
                        && let Some(p) = crate::mac::choose_folder(Some(&self.set.import_to))
                    {
                        self.set.import_to = p;
                    }
                    ui.add(egui::Label::new(short(&self.set.import_to)).truncate());
                });
                ui.end_row();

                ui.checkbox(&mut self.set.import_twice, tr("Backup"));
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(self.set.import_twice, |ui| {
                        if ui.button(tr("Choose…")).clicked()
                            && let Some(p) = crate::mac::choose_folder(self.set.import_backup.as_deref())
                        {
                            self.set.import_backup = Some(p);
                        }
                        let t = self.set.import_backup.as_deref().map_or_else(|| tr("Best on another disk").to_owned(), short);
                        ui.add(egui::Label::new(t).truncate());
                    });
                });
                ui.end_row();

                ui.label(egui::RichText::new(tr("Folders")).color(WEAK));
                egui::ComboBox::from_id_salt("import-layout")
                    .selected_text(Layout::ALL.iter().find(|l| l.0 == self.set.import_layout).map_or("", |l| tr(l.2)))
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for (l, _, label) in Layout::ALL {
                            ui.selectable_value(&mut self.set.import_layout, l, tr(label));
                        }
                    });
                ui.end_row();

                ui.label(egui::RichText::new(tr("Name of the shoot")).color(WEAK));
                ui.add(egui::TextEdit::singleline(&mut f.name).hint_text(tr("Not required")).desired_width(220.0));
                ui.end_row();
            });
            ui.add_space(4.0);
            let today = kit::local_time(scan::seconds(Ok(std::time::SystemTime::now()))).map_or([2026, 1, 1], |[y, m, d, ..]| [y, m, d]);
            let example = self.set.import_to.join(self.set.import_layout.folder(today, &clean(&f.name)));
            ui.label(egui::RichText::new(trf("Photos from today would go to {}", &[&short(&example)])).size(12.0).color(WEAK));
            ui.add_space(6.0);
            ui.checkbox(&mut f.only_new, tr("Only what hasn't been imported yet"));
            ui.label(egui::RichText::new(tr("Every copy is checked against the original. Nothing is overwritten or deleted from the card.")).size(12.0).color(WEAK));
            if let Some(t) = &f.error {
                ui.label(egui::RichText::new(t).color(kit::REJECTED));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let some = matches!(&f.found, Some(Ok(s)) if s.photos + s.videos > 0);
                let ready = some && (!self.set.import_twice || self.set.import_backup.is_some());
                go = ui.add_enabled(ready, egui::Button::new(tr("Import"))).clicked();
                stop = ui.button(tr("Cancel")).clicked();
            });
        });
        let close = stop || modal.should_close();
        if go && let Some(from) = f.from.clone() {
            let plan = Plan {
                from,
                to: self.set.import_to.clone(),
                backup: self.set.import_backup.clone().filter(|_| self.set.import_twice),
                layout: self.set.import_layout,
                name: f.name.clone(),
                only_new: f.only_new,
            };
            f.error = refuse(&plan);
            if f.error.is_none() {
                self.begin_import(ctx, plan);
                return;
            }
        }
        if !close {
            self.form = Some(f);
        }
        if let Some(p) = look {
            self.look_at_card(ctx, p);
        }
    }

    fn import_report(&mut self, ctx: &egui::Context) {
        let Some(made) = self.imported.take() else { return };
        let mut close = false;
        let mut open = None;
        let modal = egui::Modal::new(egui::Id::unique("imported")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
            ui.set_width(460.0);
            let r = match &made {
                Err(t) => {
                    ui.label(egui::RichText::new(tr("Nothing was imported")).size(15.0).strong());
                    ui.add_space(4.0);
                    ui.label(t);
                    ui.add_space(8.0);
                    close = ui.button(tr("Close")).clicked();
                    return;
                }
                Ok(r) => r,
            };
            let title = if r.stopped {
                tr("The import was stopped")
            } else if r.failed.is_empty() {
                tr("Imported and checked")
            } else {
                tr("Some files were not imported")
            };
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.add_space(4.0);
            let copied = lang::count(r.copied, "file|files");
            ui.label(if r.backup { trf("Copied to both places: {}", &[&copied]) } else { trf("Copied: {}", &[&copied]) });
            if r.skipped > 0 {
                ui.label(trf("Already imported before: {}", &[&lang::count(r.skipped, "file|files")]));
            }
            if r.other > 0 {
                let t = trf("Only on the card, not photos or videos: {}", &[&lang::count(r.other, "file|files")]);
                ui.label(egui::RichText::new(t).color(WEAK));
            }
            if !r.failed.is_empty() {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(trf("Failed: {}", &[&lang::count(r.failed.len(), "file|files")])).color(kit::REJECTED));
                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                    for (name, why) in &r.failed {
                        ui.label(egui::RichText::new(format!("{name}: {why}")).size(12.0));
                    }
                });
            }
            if !r.whole() {
                ui.label(egui::RichText::new(tr("Don't erase the card yet.")).strong());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(f) = &r.folder
                    && ui.button(tr("Show photos")).clicked()
                {
                    open = Some(f.clone());
                }
                if r.whole() && self.cards.contains(&r.from) && ui.button(tr("Eject the card")).clicked() {
                    let from = r.from.clone();
                    self.in_background(ctx, move || {
                        let done = std::process::Command::new("/usr/sbin/diskutil").arg("eject").arg(&from).output();
                        let ok = done.is_ok_and(|o| o.status.success());
                        crate::actions::Outcome::Said(if ok { tr("The card can be removed") } else { tr("The card couldn't be ejected, something is still using it") }.to_owned())
                    });
                    close = true;
                }
                close |= ui.button(tr("Close")).clicked();
            });
        });
        if let Some(f) = open {
            if self.viewer.is_some() {
                self.close_viewer();
            }
            self.open_folder(f);
        } else if !close && !modal.should_close() {
            self.imported = Some(made);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Card {
        base: PathBuf,
        learned: Mutex<HashSet<u64>>,
    }

    impl Drop for Card {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    impl Card {
        fn new(name: &str, files: &[(&str, &[u8])]) -> Self {
            let base = std::env::temp_dir().join(format!("blesk-import-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            for d in ["card", "photos", "backup"] {
                std::fs::create_dir_all(base.join(d)).unwrap();
            }
            let c = Self { base, learned: Mutex::default() };
            files.iter().for_each(|(n, d)| c.put(n, d));
            c
        }

        /// A file on the card from 2 May 2024 around noon.
        fn put(&self, name: &str, data: &[u8]) {
            let p = self.base.join("card").join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, data).unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_714_644_000);
            File::options().write(true).open(&p).unwrap().set_times(FileTimes::new().set_modified(t)).unwrap();
        }

        fn plan(&self, backup: bool) -> Plan {
            Plan {
                from: self.base.join("card"),
                to: self.base.join("photos"),
                backup: backup.then(|| self.base.join("backup")),
                layout: Layout::Day,
                name: String::new(),
                only_new: true,
            }
        }

        fn run(&self, plan: &Plan) -> Report {
            let known = self.learned.lock().unwrap().clone();
            run(plan, &known, &Progress::default(), &|m| self.learned.lock().unwrap().extend(m)).unwrap()
        }

        fn all(&self, dir: &str) -> Vec<String> {
            let mut out = Vec::new();
            let mut todo = vec![self.base.join(dir)];
            while let Some(d) = todo.pop() {
                for e in std::fs::read_dir(d).unwrap().flatten() {
                    if e.path().is_dir() {
                        todo.push(e.path());
                    } else {
                        out.push(e.path().strip_prefix(self.base.join(dir)).unwrap().to_string_lossy().into_owned());
                    }
                }
            }
            out.sort();
            out
        }

        fn read(&self, p: &str) -> Vec<u8> {
            std::fs::read(self.base.join(p)).unwrap()
        }
    }

    #[test]
    fn everything_arrives_to_both_places() {
        let big: Vec<u8> = (0..CHUNK * 2 + 77).map(|i| (i / 777) as u8).collect();
        let c = Card::new("both", &[
            ("DCIM/100MSDCF/A1.ARW", &big), ("DCIM/100MSDCF/A1.JPG", b"jpg"), ("DCIM/100MSDCF/A1.xmp", b"xmp"),
            ("PRIVATE/CLIP/C1.MP4", b"video"), ("PRIVATE/THMBNL/C1T01.JPG", b"menu"), ("PRIVATE/C1M01.XML", b"x"), ("DCIM/.hidden.jpg", b"h"),
        ]);
        let before = c.all("card");
        let r = c.run(&c.plan(true));
        assert!(r.whole() && (r.copied, r.skipped, r.other) == (4, 0, 1), "{r:?}");
        let want = ["2024-05-02/A1.ARW", "2024-05-02/A1.JPG", "2024-05-02/A1.xmp", "2024-05-02/C1.MP4"];
        assert_eq!(c.all("photos"), want);
        assert_eq!(c.all("backup"), want);
        assert!(c.read("photos/2024-05-02/A1.ARW") == big && c.read("backup/2024-05-02/A1.ARW") == big);
        let m = std::fs::metadata(c.base.join("photos/2024-05-02/A1.ARW")).unwrap();
        assert_eq!(scan::seconds(m.modified()), 1_714_644_000, "the date of the file stays");
        assert_eq!(c.all("card"), before, "the card stays as it was");
        assert_eq!(r.folder, Some(c.base.join("photos/2024-05-02")));
    }

    #[test]
    fn nothing_is_overwritten() {
        let c = Card::new("safe", &[("100/A1.ARW", b"one"), ("100/A1.JPG", b"one jpg"), ("101/A1.ARW", b"two"), ("100/B.JPG", b"same")]);
        let there = c.base.join("photos/2024-05-02");
        std::fs::create_dir_all(&there).unwrap();
        // Another photo of the same name and size, and a photo that has already been copied by hand.
        std::fs::write(there.join("A1.JPG"), b"my work").unwrap();
        std::fs::write(there.join("B.JPG"), b"same").unwrap();
        let r = c.run(&c.plan(false));
        assert!(r.whole() && (r.copied, r.skipped) == (3, 1), "{r:?}");
        assert_eq!(c.read("photos/2024-05-02/A1.JPG"), b"my work");
        let all = c.all("photos");
        assert_eq!(all.len(), 5, "{all:?}");
        // The pair stays together: the RAW and the JPG have the same new name.
        let jpg = all.iter().find(|n| n.ends_with(".JPG") && c.read(&format!("photos/{n}")) == b"one jpg").unwrap();
        assert_eq!(c.read(&format!("photos/{}", jpg.replace(".JPG", ".ARW"))), b"one");
    }

    #[test]
    fn only_new_photos_come_next_time() {
        let c = Card::new("again", &[("A.JPG", b"a"), ("B.JPG", b"b")]);
        assert_eq!(c.run(&c.plan(false)).copied, 2);
        // A photo thrown away while sorting does not come back; a new one does.
        std::fs::remove_file(c.base.join("photos/2024-05-02/A.JPG")).unwrap();
        c.put("C.JPG", b"c");
        let r = c.run(&c.plan(false));
        assert_eq!((r.copied, r.skipped), (1, 2));
        assert_eq!(c.all("photos"), ["2024-05-02/B.JPG", "2024-05-02/C.JPG"]);
        // A backup asked for later gets everything and the first place stays as it is.
        let r = c.run(&c.plan(true));
        assert!(r.whole() && r.copied == 3, "{r:?}");
        assert_eq!((c.all("photos").len(), c.all("backup").len()), (2, 3));
        let r = c.run(&Plan { only_new: false, ..c.plan(false) });
        assert_eq!((r.copied, c.all("photos").len()), (1, 3));
    }

    #[test]
    fn a_failed_backup_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let c = Card::new("fail", &[("A.JPG", b"a")]);
        let backup = c.base.join("backup");
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = c.run(&c.plan(true));
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!r.whole() && r.copied == 0 && r.failed.len() == 1, "{r:?}");
        assert_eq!(c.all("photos"), ["2024-05-02/A.JPG"], "the first copy is good");
        // The next attempt adds what is missing.
        let r = c.run(&c.plan(true));
        assert!(r.whole() && r.copied == 1);
        assert_eq!(c.all("backup"), ["2024-05-02/A.JPG"]);
    }

    #[test]
    fn stopping_leaves_no_halves() {
        let c = Card::new("stop", &[("A.JPG", &[7; CHUNK * 3])]);
        let p = Progress::default();
        p.stop.store(true, Ordering::Relaxed);
        let r = run(&c.plan(true), &HashSet::new(), &p, &|_| ()).unwrap();
        assert!(r.stopped && !r.whole() && r.copied == 0);
        // Stopped in the middle of a file.
        let e = survey(&c.base.join("card")).unwrap().groups[0][0].clone();
        assert!(copy(&e, &[c.base.join("photos/A.JPG")], &p).is_err());
        assert!(c.all("photos").is_empty() && c.all("backup").is_empty());
    }

    #[test]
    fn senseless_places_are_refused() {
        let c = Card::new("refuse", &[("A.JPG", b"a")]);
        let plan = c.plan(true);
        let bad = |p: Plan| run(&p, &HashSet::new(), &Progress::default(), &|_| ()).is_err();
        assert!(bad(Plan { to: plan.from.clone(), ..plan.clone() }));
        assert!(bad(Plan { backup: Some(plan.to.clone()), ..plan.clone() }));
        assert!(bad(Plan { to: "/no/such/place".into(), ..plan.clone() }));
        assert!(bad(Plan { from: "/no/such/card".into(), ..plan }));
        assert_eq!(c.all("card"), ["A.JPG"]);
    }

    #[test]
    fn folders_by_date() {
        let day = [2024, 5, 2];
        assert_eq!(Layout::YearDay.folder(day, ""), Path::new("2024/2024-05-02"));
        assert_eq!(Layout::YearMonthDay.folder(day, "Wedding"), Path::new("2024/05/02 Wedding"));
        assert_eq!(Layout::Day.folder(day, &clean(" a/b: c ")), Path::new("2024-05-02 a-b- c"));
        assert_eq!(Layout::One.folder(day, &clean("../x")), Path::new("-x"));
        for (l, code, _) in Layout::ALL {
            assert_eq!(Layout::from_code(code), l);
        }
    }

    /// `CARD=<folder> TO=<empty folder> cargo test --release import_of_a_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn import_of_a_real_card() {
        let get = |n| PathBuf::from(std::env::var_os(n).unwrap());
        let plan = Plan { from: get("CARD"), to: get("TO"), backup: std::env::var_os("BACKUP").map(PathBuf::from), layout: Layout::YearDay, name: "Test".into(), only_new: true };
        let t = Instant::now();
        let r = run(&plan, &HashSet::new(), &Progress::default(), &|_| ()).unwrap();
        println!("{r:?} in {:.1?}", t.elapsed());
        assert!(r.whole());
        let again = run(&plan, &HashSet::new(), &Progress::default(), &|_| ()).unwrap();
        assert!(again.copied == 0 && again.skipped == r.copied, "{again:?}");
    }

    #[test]
    fn damage_changes_the_sum() {
        let sum = |d: &[u8]| {
            let mut s = Sum(1);
            s.add(d);
            s.0
        };
        let d: Vec<u8> = (0..999).map(|i| i as u8).collect();
        for at in [0, 500, 998] {
            let mut x = d.clone();
            x[at] ^= 1;
            assert_ne!(sum(&d), sum(&x));
        }
        let mut swapped = d.clone();
        swapped.swap(8, 16);
        assert_ne!(sum(&d), sum(&swapped));
    }
}
