//! The better fill: a LaMa model that continues lines and textures. It is not a part of the app, it is downloaded
//! only when the user asks for it, runs on this Mac and leaves the memory soon after use.

use crate::disk;
use crate::lang::tr;
use crate::mac;
use eframe::egui;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Side of the square the model works with.
pub const SIDE: usize = 800;
/// How long the model waits in memory for another use.
const REST: Duration = Duration::from_secs(45);

/// One exact version, so that nothing else can come even if the source changes. Licensed under Apache 2.0.
const SOURCE: &str = "https://huggingface.co/mlboydaisuke/LaMa-CoreML/resolve/418f306092118b5d886d12d93a7f424823dd12b1/LaMa.mlpackage/";

struct Part {
    path: &'static str,
    size: u64,
    sum: &'static str,
}

const PARTS: [Part; 3] = [
    Part { path: "Manifest.json", size: 617, sum: "c814fff3cedf827c044094545ef80b0280b6cb8dd0e5c0bcf69fd31921191e58" },
    Part {
        path: "Data/com.apple.CoreML/model.mlmodel",
        size: 1_101_809,
        sum: "06a100ef99e0fd16326a3a8c4a687d13f7b26f544ea906a75338932d8554f953",
    },
    Part {
        path: "Data/com.apple.CoreML/weights/weight.bin",
        size: 215_544_960,
        sum: "d0541f6044a94cd4982bfdac074fc1ccfe11d8f1f590c299d6b5071b501fc184",
    },
];

/// Size of the download in megabytes.
pub const MEGABYTES: u64 = 217;

fn place() -> Option<PathBuf> {
    // Measurements in tests may use a model that is already prepared.
    if cfg!(test) {
        return std::env::var_os("MODEL").map(PathBuf::from);
    }
    Some(disk::support_dir()?.join("fill-1.mlmodelc"))
}

const UNKNOWN: u8 = 0;
const MISSING: u8 = 1;
const READY: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Is the model downloaded?
pub fn ready() -> bool {
    if STATE.load(Ordering::Relaxed) == UNKNOWN {
        let there = place().is_some_and(|p| p.is_dir());
        STATE.store(if there { READY } else { MISSING }, Ordering::Relaxed);
    }
    STATE.load(Ordering::Relaxed) == READY
}

// ---------------------------------------------------------------- filling

struct Loaded {
    model: mac::Model,
    used: Instant,
}

static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// Fills the marked points of a square picture. `None` when there is no model or it does not work here.
pub fn fill(rgb: &[[u8; 3]], hole: &[bool]) -> Option<Vec<[u8; 3]>> {
    if !ready() {
        return None;
    }
    let mut l = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if l.is_none() {
        let Some(model) = place().and_then(|p| mac::Model::load(&p)) else {
            // Damaged or unusable here: the panel offers the download again.
            STATE.store(MISSING, Ordering::Relaxed);
            return None;
        };
        *l = Some(Loaded { model, used: Instant::now() });
        std::thread::spawn(rest);
    }
    let l = l.as_mut()?;
    let out = l.model.fill(rgb, hole, SIDE);
    l.used = Instant::now();
    out
}

/// The model takes hundreds of megabytes, so it leaves once it is not needed.
fn rest() {
    loop {
        std::thread::sleep(REST / 3);
        let mut l = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if l.as_ref().is_none_or(|l| l.used.elapsed() >= REST) {
            *l = None;
            return;
        }
    }
}

/// Deletes the downloaded model. Finished fills stay.
pub fn remove() {
    let mut l = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    *l = None;
    STATE.store(MISSING, Ordering::Relaxed);
    if let Some(p) = place() {
        let _ = std::fs::remove_dir_all(p);
    }
}

// ---------------------------------------------------------------- download

#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    stop: AtomicBool,
}

impl Progress {
    pub fn share(&self) -> f32 {
        let all: u64 = PARTS.iter().map(|p| p.size).sum();
        (self.done.load(Ordering::Relaxed) as f32 / all as f32).min(1.0)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// The running download and how the last one ended; `Ok(false)` means that it was stopped.
static JOB: Mutex<Option<Arc<Progress>>> = Mutex::new(None);
static ENDED: Mutex<Option<Result<bool, String>>> = Mutex::new(None);

pub fn job() -> Option<Arc<Progress>> {
    JOB.lock().ok()?.clone()
}

/// The result of a finished download, once.
pub fn ended() -> Option<Result<bool, String>> {
    ENDED.lock().ok()?.take()
}

pub fn download(ctx: &egui::Context) {
    let Ok(mut job) = JOB.lock() else { return };
    if job.is_some() {
        return;
    }
    let p = Arc::new(Progress::default());
    *job = Some(p.clone());
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let made = std::panic::catch_unwind(|| install(&p)).unwrap_or_else(|_| Err(tr("The download failed.").into()));
        if let Ok(mut e) = ENDED.lock() {
            *e = Some(made);
        }
        if let Ok(mut j) = JOB.lock() {
            *j = None;
        }
        ctx.request_repaint();
    });
}

fn install(p: &Progress) -> Result<bool, String> {
    let failed = || tr("The download couldn't be saved. Is there enough space on the disk?").to_owned();
    let to = place().ok_or_else(failed)?;
    let dir = disk::cache_dir().ok_or_else(failed)?.join("fill.mlpackage");
    // Leftovers of an interrupted download.
    let _ = std::fs::remove_dir_all(&dir);
    let made = fetch(SOURCE, &PARTS, &dir, p).and_then(|done| {
        if !done {
            return Ok(false);
        }
        let ready = mac::compile_model(&dir).ok_or(tr("macOS couldn't prepare the model."))?;
        // Beside the target first: the last step is a single rename, half a model never stays there.
        let near = to.with_extension("new");
        let _ = std::fs::remove_dir_all(&near);
        let moved = std::fs::rename(&ready, &near).is_ok() || copy(&ready, &near).is_ok();
        let _ = std::fs::remove_dir_all(&ready);
        let _ = std::fs::remove_dir_all(&to);
        if !moved || std::fs::rename(&near, &to).is_err() {
            let _ = std::fs::remove_dir_all(&near);
            return Err(failed());
        }
        STATE.store(READY, Ordering::Relaxed);
        Ok(true)
    });
    let _ = std::fs::remove_dir_all(&dir);
    made
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let to = to.join(e.file_name());
        if e.file_type()?.is_dir() { copy(&e.path(), &to)? } else { std::fs::copy(e.path(), to).map(|_| ())? }
    }
    Ok(())
}

/// Downloads all the parts and compares each with its known checksum. `false` when stopped.
fn fetch(source: &str, parts: &[Part], dir: &Path, p: &Progress) -> Result<bool, String> {
    let offline = || tr("The download failed. Check the internet connection and try again.").to_owned();
    let unsaved = |_| tr("The download couldn't be saved. Is there enough space on the disk?").to_owned();
    for part in parts {
        let to = dir.join(part.path);
        std::fs::create_dir_all(to.parent().unwrap_or(dir)).map_err(unsaved)?;
        let mut file = File::create(&to).map_err(unsaved)?;
        // The system's own tool; it ends by itself when nobody reads from it any more.
        let mut run = Command::new("/usr/bin/curl")
            .args(["-q", "-sfL", "--proto", if cfg!(test) { "=https,file" } else { "=https" }, "--proto-redir", "=https"])
            .args(["--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "30", "--"])
            .arg(format!("{source}{}", part.path))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| offline())?;
        let Some(mut from) = run.stdout.take() else { return Err(offline()) };
        let (mut sum, mut len, mut buf) = (mac::Sha256::new(), 0u64, vec![0; 256 << 10]);
        let read = loop {
            if p.stopped() {
                break Ok(false);
            }
            match from.read(&mut buf) {
                Ok(0) => break Ok(true),
                Ok(n) => {
                    len += n as u64;
                    // More than expected can't be the right file, it must not fill the disk.
                    if len > part.size {
                        break Ok(true);
                    }
                    sum.add(&buf[..n]);
                    if let Err(e) = file.write_all(&buf[..n]) {
                        break Err(unsaved(e));
                    }
                    p.done.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => break Err(offline()),
            }
        };
        let whole = matches!(read, Ok(true)) && len <= part.size;
        if !whole {
            let _ = run.kill();
        }
        let ok = run.wait().is_ok_and(|s| s.success());
        if !read? {
            return Ok(false);
        }
        if whole && !ok {
            return Err(offline());
        }
        if len != part.size || sum.finish() != part.sum {
            return Err(tr("The downloaded file is damaged, nothing was installed. Try it again later.").into());
        }
        file.sync_all().map_err(unsaved)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_files_are_accepted() {
        let base = std::env::temp_dir().join(format!("blesk-model-{}", std::process::id()));
        let (from, to) = (base.join("from"), base.join("to"));
        std::fs::create_dir_all(from.join("a")).unwrap();
        std::fs::write(from.join("a/one"), "abc").unwrap();
        let source = format!("file://{}/", from.display());
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let part = |size, sum| [Part { path: "a/one", size, sum }];
        let p = Progress::default();
        assert_eq!(fetch(&source, &part(3, ABC), &to, &p), Ok(true));
        assert_eq!(std::fs::read(to.join("a/one")).unwrap(), b"abc");
        assert_eq!(p.done.load(Ordering::Relaxed), 3);
        assert!(fetch(&source, &part(3, "00"), &to, &p).is_err(), "a different content");
        assert!(fetch(&source, &part(2, ABC), &to, &p).is_err(), "longer than expected");
        assert!(fetch(&source, &part(4, ABC), &to, &p).is_err(), "shorter than expected");
        assert!(fetch(&source, &[Part { path: "none", size: 3, sum: ABC }], &to, &p).is_err());
        assert!(fetch("http://127.0.0.1:9/", &part(3, ABC), &to, &p).is_err(), "only a safe connection");
        p.stop();
        assert_eq!(fetch(&source, &part(3, ABC), &to, &p), Ok(false));
        std::fs::remove_dir_all(base).unwrap();
        assert_eq!(PARTS.iter().map(|p| p.size).sum::<u64>().div_ceil(1_000_000), MEGABYTES);
        assert!(SOURCE.starts_with("https://") && PARTS.iter().all(|p| p.sum.len() == 64));
    }

    /// The whole way with the real files: `MODEL=<folder that does not exist> cargo test --release real_download -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_download() {
        assert!(!place().unwrap().exists() && !ready());
        let t = Instant::now();
        assert_eq!(install(&Progress::default()), Ok(true));
        println!("installed in {:.1?}", t.elapsed());
        let (mut rgb, mut hole) = (vec![[200, 120, 40]; SIDE * SIDE], vec![false; SIDE * SIDE]);
        for y in 350..450 {
            for x in 350..450 {
                (rgb[y * SIDE + x], hole[y * SIDE + x]) = ([0, 0, 255], true);
            }
        }
        for _ in 0..3 {
            let t = Instant::now();
            let out = fill(&rgb, &hole).unwrap();
            println!("filled in {:.0?}", t.elapsed());
            let c = out[400 * SIDE + 400];
            assert!(c.iter().zip([200u8, 120, 40]).all(|(a, b)| a.abs_diff(b) < 25), "{c:?}");
        }
        remove();
        assert!(!ready() && !place().unwrap().exists() && fill(&rgb, &hole).is_none());
    }
}
