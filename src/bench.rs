//! Speed measurement on a real folder: `--bench <folder> [--nas]`. Only reads the photos.
//! `--nas` imitates a slow disk over the network; it is an estimate, not a measurement of a real NAS.

use crate::decode::{self, Kind, Meta};
use crate::disk::{self, READ_BYTES, READS};
use crate::scan::Item;
use crate::thumbs::{self, Tier};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn timed<R>(what: &str, f: impl FnOnce() -> R) -> R {
    let (r, b) = (READS.load(Ordering::Relaxed), READ_BYTES.load(Ordering::Relaxed));
    let t = Instant::now();
    let out = f();
    let took = ms(t);
    let r = READS.load(Ordering::Relaxed) - r;
    let b = (READ_BYTES.load(Ordering::Relaxed) - b) as f64 / 1e6;
    println!("{what}: {took:.1} ms ({r} reads, {b:.1} MB)");
    out
}

/// Returns the number of photos for which the work failed.
fn all(items: &[Arc<Item>], threads: usize, f: impl Fn(&Item) -> bool + Sync) -> usize {
    let (n, bad) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(i) = items.get(n.fetch_add(1, Ordering::Relaxed)) {
                    if !f(i) {
                        bad.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    bad.into_inner()
}

pub fn run(folder: &Path, nas: bool, skip: usize, count: usize) {
    disk::SIMULATE.store(nas, Ordering::Relaxed);
    let t = Instant::now();
    let Some(l) = crate::scan::list(folder) else {
        println!("cannot read the folder");
        return;
    };
    println!("folder listing: {} photos in {:.1} ms", l.items.len(), ms(t));
    let go = || true;
    let cache = std::env::temp_dir().join(format!("blesk-bench-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&cache);

    for kind in [Kind::Raw, Kind::Image] {
        let some: Vec<_> = l.items.iter().filter(|i| i.kind == kind).skip(skip).take(count).cloned().collect();
        let Some(one) = some.first() else { continue };
        println!("--- {kind:?}, the first one has {} MB", one.size >> 20);
        let threads = thumbs::workers();
        let thumb = |i: &Item| thumbs::make(i, Tier::Normal, Some(&cache), true, &go).is_some();
        let tiny = |i: &Item| thumbs::make(i, Tier::Mini, Some(&cache), true, &go).is_some();
        if one.remote {
            timed("tiny thumbnails", || all(&some, threads, tiny));
        }
        let what = format!("thumbnails of {} photos", some.len());
        let bad = timed(&what, || all(&some, threads, thumb));
        let again = timed("  second time", || all(&some, threads, thumb));
        println!("  failed: {bad} and {again}");
        timed("full screen, immediate", || decode::quick(one, 3456, Some(decode::Cache { dir: &cache, keep: decode::Keep::Whole }), &go).is_some());
        for px in [3456, 3456, 20_000] {
            let what = format!("full screen, sharp ({px})");
            let d = timed(&what, || decode::system(one, px, None, &go));
            println!("  {:?}", d.map(|d| (d.px.size, d.full)));
        }
        let odd = AtomicUsize::new(0);
        timed("dates and dimensions", || {
            all(&some, 4, |i| disk::in_turn(i.remote, true, || decode::meta(i)).is_some())
        });
        if !nas {
            // The fast header read must give the same result as the system.
            all(&some, threads, |i| {
                let want = decode::info(i, &go).map(|x| Meta { taken: x.taken, size: x.size, more: None });
                let got = decode::meta(i).map(|m| Meta { more: None, ..m });
                if want != got && odd.fetch_add(1, Ordering::Relaxed) == 0 {
                    println!("  difference: {want:?} / {got:?}");
                }
                true
            });
            println!("  differs from the system: {}", odd.into_inner());
        }
    }
    // This measurement's own temporary folder.
    let _ = std::fs::remove_dir_all(&cache);
}
