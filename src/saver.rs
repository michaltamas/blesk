//! Writing settings in the background. Changes of the same photo go one after another and the app
//! does not close until they are on disk.

use crate::lang::tr;
use crate::actions::Outcome;
use crate::scan::Item;
use crate::settings::{self, Change};
use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Queue {
    jobs: Vec<(Arc<Item>, Change)>,
    busy: Option<PathBuf>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    q: Mutex<Queue>,
    bell: Condvar,
}

pub struct Saver {
    shared: Arc<Shared>,
}

impl Saver {
    pub fn new(tx: Sender<Outcome>, ctx: &egui::Context) -> Self {
        let shared = Arc::new(Shared::default());
        let (s, ctx) = (shared.clone(), ctx.clone());
        std::thread::spawn(move || work(&s, &tx, &ctx));
        Self { shared }
    }

    pub fn send(&self, item: &Arc<Item>, change: Change) {
        if let Ok(mut q) = self.shared.q.lock() {
            // What is not written yet is joined into one write.
            match q.jobs.iter_mut().find(|j| j.0.path == item.path) {
                Some((_, c)) => {
                    c.age = change.age.max(c.age);
                    c.look = change.look.or(c.look.take());
                    c.stars = change.stars.or(c.stars);
                    c.label = change.label.or(c.label);
                    c.versions = change.versions.or(c.versions.take());
                    c.words = change.words.or(c.words.take());
                    c.caption = change.caption.or(c.caption.take());
                }
                None => q.jobs.push((item.clone(), change)),
            }
        }
        self.shared.bell.notify_all();
    }

    /// The photo is about to be deleted, what still waits to be written is no longer needed.
    pub fn forget(&self, item: &Item) {
        if let Ok(mut q) = self.shared.q.lock() {
            q.jobs.retain(|j| j.0.path != item.path);
        }
    }

    /// Waits in the background until none of these files is just being written. Otherwise the write could
    /// finish after deleting and the photo would be back.
    pub fn free(&self, files: Vec<PathBuf>) -> impl FnOnce() + Send + 'static {
        let s = self.shared.clone();
        move || {
            let until = Instant::now() + Duration::from_secs(60);
            let Ok(mut q) = s.q.lock() else { return };
            while q.busy.as_ref().is_some_and(|b| files.contains(b)) && Instant::now() < until {
                let Ok((next, _)) = s.bell.wait_timeout(q, Duration::from_millis(200)) else { return };
                q = next;
            }
        }
    }

    /// Waits until everything is written.
    pub fn finish(&self) {
        let until = Instant::now() + Duration::from_secs(60);
        let Ok(mut q) = self.shared.q.lock() else { return };
        while (q.busy.is_some() || !q.jobs.is_empty()) && Instant::now() < until {
            let Ok((next, _)) = self.shared.bell.wait_timeout(q, Duration::from_millis(200)) else { return };
            q = next;
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.finish();
        if let Ok(mut q) = self.shared.q.lock() {
            q.closed = true;
        }
        self.shared.bell.notify_all();
    }
}

fn work(s: &Shared, tx: &Sender<Outcome>, ctx: &egui::Context) {
    // The window may have sent another change before it learned about the new state of the file.
    let mut next: HashMap<(u64, u64), Arc<Item>> = HashMap::new();
    loop {
        let (mut item, change) = {
            let Ok(mut q) = s.q.lock() else { return };
            loop {
                if !q.jobs.is_empty() {
                    let job = q.jobs.remove(0);
                    q.busy = Some(job.0.path.clone());
                    break job;
                }
                if q.closed {
                    return;
                }
                let Ok(g) = s.bell.wait(q) else { return };
                q = g;
            }
        };
        for _ in 0..next.len() {
            match next.get(&(item.id, item.stamp())) {
                Some(n) => item = n.clone(),
                None => break,
            }
        }
        let made = std::panic::catch_unwind(|| settings::save(&item, &change));
        let made = made.unwrap_or_else(|_| Err(tr("The settings couldn't be saved.").into())).map(Arc::new);
        if let Ok(n) = &made {
            next.insert((item.id, item.stamp()), n.clone());
        }
        let _ = tx.send(Outcome::Written { old: item, new: made, stars: change.stars, label: change.label, age: change.age });
        if let Ok(mut q) = s.q.lock() {
            q.busy = None;
        }
        s.bell.notify_all();
        ctx.request_repaint();
    }
}
