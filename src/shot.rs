//! `--screenshot <file.png>`: the program starts normally, draws about 120 frames,
//! saves a picture of its window and exits. Used to check a build.

use eframe::egui::{self, ViewportCommand};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FRAMES: u32 = 120;

/// `--exit-test <count>`: that many times opens a photo full screen, flips through a few more
/// and closes it. Prints how long the list took to appear and the longest pause in drawing.
pub struct Probe {
    left: u32,
    since: Option<Instant>,
    open: bool,
    /// How many frames have arrived since the switch and when the last one did.
    frames: u32,
    last: Instant,
    ready: f64,
    gap: f64,
    stepped: Instant,
    worst: f64,
    lost: u32,
    /// How many photos the test jumps by.
    pub stride: isize,
}

#[derive(PartialEq)]
pub enum Act {
    Nothing,
    Open,
    Next,
    Close,
}

impl Probe {
    pub fn new(count: u32) -> Self {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20 + count as u64 * 4));
            println!("the window stopped drawing");
            std::process::exit(1);
        });
        let now = Instant::now();
        Self {
            left: count,
            since: None,
            open: false,
            frames: 0,
            last: now,
            ready: 0.0,
            gap: 0.0,
            stepped: now,
            worst: 0.0,
            lost: 0,
            stride: 97,
        }
    }

    /// Called at the end of a frame that began at `began`.
    pub fn tick(&mut self, ctx: &egui::Context, loaded: bool, visible: bool, began: Instant) -> Act {
        ctx.request_repaint();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let Some(t) = self.since else {
            if loaded {
                self.switch(true);
                return Act::Open;
            }
            return Act::Nothing;
        };
        self.frames += 1;
        self.gap = self.gap.max(ms(began - self.last));
        self.last = began;
        // The second frame after a switch already has the new content and window size; when the
        // third begins, the second has been handed to the display.
        if self.frames == 3 {
            self.ready = ms(began - t);
        }
        let limit = if self.open { 900 } else { 1300 };
        if t.elapsed() < Duration::from_millis(limit) {
            if self.open && self.stepped.elapsed() > Duration::from_millis(150) {
                self.stepped = Instant::now();
                return Act::Next;
            }
            return Act::Nothing;
        }
        let what = if self.open { "opening" } else { "  closing" };
        println!("{what}: done in {:.0} ms, longest pause {:.0} ms", self.ready, self.gap);
        self.worst = self.worst.max(self.gap);
        if self.open {
            self.switch(false);
            return Act::Close;
        }
        println!("    selection visible in the list: {}", if visible { "yes" } else { "NO" });
        self.lost += u32::from(!visible);
        self.left -= 1;
        if self.left == 0 {
            println!("worst pause: {:.0} ms, selection off screen: {}×", self.worst, self.lost);
            std::process::exit(0);
        }
        self.switch(true);
        Act::Open
    }

    fn switch(&mut self, open: bool) {
        let now = Instant::now();
        (self.open, self.since, self.last, self.stepped) = (open, Some(now), now, now);
        (self.frames, self.ready, self.gap) = (0, 0.0, 0.0);
    }
}

pub struct Shot {
    file: PathBuf,
    frame: u32,
}

impl Shot {
    pub fn new(file: PathBuf) -> Self {
        // If the window does not draw for any reason, the check must not hang forever.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(45));
            eprintln!("screenshot failed: the window is not drawing");
            std::process::exit(1);
        });
        Self { file, frame: 0 }
    }

    /// Until the picture is ready, the last frame waits.
    pub fn tick(&mut self, ctx: &egui::Context, ready: bool) {
        ctx.request_repaint();
        if self.frame + 1 == FRAMES && !ready {
            return;
        }
        self.frame += 1;
        if self.frame != FRAMES {
            return;
        }
        let file = self.file.clone();
        let done = egui::ScreenshotCallback::new(move |img| {
            let [w, h] = img.resolution();
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b(), 255]).collect();
            if let Some(d) = file.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let r = image::save_buffer(&file, &rgba, w as u32, h as u32, image::ColorType::Rgba8);
            match r {
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    eprintln!("screenshot failed: {e}");
                    std::process::exit(1);
                }
            }
        });
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(done));
    }
}
