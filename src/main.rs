//! Fast photo browser including RAW files.

mod app;
mod bench;
mod browser;
mod color;
mod compare;
mod content;
mod decode;
mod detail;
mod disk;
mod kit;
mod lang;
mod loader;
mod mac;
mod mask;
mod movie;
mod model;
mod rating;
mod retouch;
mod saver;
mod raw;
mod native;
mod map;
mod news;
mod words;
mod scan;
mod shot;
mod similar;
mod thumbs;
mod actions;
mod edit;
mod panel;
mod people;
mod pick;
mod presets;
mod sky;
mod stage;
mod embed;
mod frame;
mod helper;
mod select;
mod smudge;
mod settings;
mod editor;
mod export;
mod film;
mod finder;
mod history;
mod focus;
mod import;
mod tree;
mod upright;
mod viewer;
mod xmp;

use app::{App, Settings};
use eframe::egui;
use std::path::PathBuf;

/// Command line options. Apart from `--screenshot` they are only for testing.
#[derive(Default)]
struct Args {
    pick: bool,
    shortcuts: bool,
    screenshot: Option<PathBuf>,
    open: Option<PathBuf>,
    list: bool,
    photo: Option<usize>,
    offer: bool,
    edit: Option<String>,
    menu: bool,
    window: Option<String>,
    strip: bool,
    tree: bool,
    zoom: Option<f32>,
    thumb: Option<f32>,
    sort: Option<String>,
    search: Option<String>,
    stars: bool,
    full: bool,
    nas: bool,
    least: Option<u8>,
    exit_test: Option<u32>,
    lang: Option<String>,
    import: Option<PathBuf>,
    similar: bool,
    eyes: bool,
    best: bool,
    hazy: bool,
    content: bool,
    compare: Option<usize>,
}

fn args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args_os().skip(1);
    while let Some(x) = it.next() {
        let mut text = || it.next().and_then(|v| v.into_string().ok());
        match x.to_str() {
            Some("--similar") => a.similar = true,
            Some("--eyes") => a.eyes = true,
            Some("--best") => a.best = true,
            Some("--hazy") => a.hazy = true,
            Some("--content") => a.content = true,
            Some("--compare") => a.compare = text().and_then(|v| v.parse().ok()),
            Some("--import") => a.import = it.next().map(PathBuf::from),
            Some("--screenshot") => a.screenshot = it.next().map(PathBuf::from),
            Some("--list") => a.list = true,
            Some("--strip") => a.strip = true,
            Some("--edit") => a.edit = Some(String::new()),
            Some("--scene") => a.edit = text(),
            Some("--menu") => a.menu = true,
            Some("--window") => a.window = text(),
            Some("--offer") => a.offer = true,
            Some("--tree") => a.tree = true,
            Some("--photo") => a.photo = text().and_then(|v| v.parse().ok()),
            Some("--zoom") => a.zoom = text().and_then(|v| v.parse().ok()),
            Some("--thumb") => a.thumb = text().and_then(|v| v.parse().ok()),
            Some("--sort") => a.sort = text(),
            Some("--search") => a.search = text(),
            Some("--stars") => a.stars = true,
            Some("--pick") => a.pick = true,
            Some("--shortcuts") => a.shortcuts = true,
            Some("--full") => a.full = true,
            Some("--exit-test") => a.exit_test = text().and_then(|v| v.parse().ok()),
            Some("--lang") => a.lang = text(),
            Some("--nas") => a.nas = true,
            Some("--least") => a.least = text().and_then(|v| v.parse().ok()),
            Some(s) if s.starts_with("-") => {}
            _ => a.open = Some(x.into()),
        }
    }
    a
}

fn main() -> eframe::Result {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    if let [flag, folder, more @ ..] = raw.as_slice()
        && flag == "--bench"
    {
        // Optionally how many photos to skip and how many to measure.
        let n: Vec<usize> = more.iter().filter_map(|m| m.to_str()?.parse().ok()).collect();
        let (skip, count) = (n.first().copied().unwrap_or(0), n.get(1).copied().unwrap_or(200));
        bench::run(folder.as_ref(), more.iter().any(|m| m == "--nas"), skip, count);
        return Ok(());
    }

    let a = args();
    // When measuring, the window must really be in front, otherwise the system does not draw it.
    let checking = a.screenshot.is_some();
    disk::SIMULATE.store(checking && a.nas, std::sync::atomic::Ordering::Relaxed);
    if !checking {
        disk::adopt_old_data();
    }
    let mut set = if checking { Settings::default() } else { Settings::load() };
    if let Some(l) = a.lang.as_deref().and_then(lang::Lang::from_code) {
        set.lang = l;
    }
    lang::set(set.lang);
    decode::LEARNED.store(set.learned, std::sync::atomic::Ordering::Relaxed);
    if a.list {
        set.grid = false;
    }
    if let Some(t) = a.thumb {
        set.thumb = t.clamp(app::THUMB_MIN, app::THUMB_MAX);
    }
    if let Some(s) = a.sort.and_then(|s| app::Sort::ALL.into_iter().find(|x| x.1 == s)) {
        set.sort = s.0;
    }

    // The check screenshot shows sample pictures, not private photos.
    let samples = std::env::current_dir().unwrap_or_default().join("samples");
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
    let open = a.open.and_then(|p| std::path::absolute(p).ok()).map(|p| {
        if !p.is_file() {
            return p;
        }
        let dir = p.parent().map(PathBuf::from);
        finder::push(p.clone());
        dir.unwrap_or(p)
    });
    let start = open
        .or_else(|| (checking && samples.is_dir()).then_some(samples))
        .or_else(|| set.folder.clone().filter(|f| disk::at_hand(f)))
        .unwrap_or_else(|| home.join("Pictures"));

    let viewport = egui::ViewportBuilder::default()
        .with_title("Blesk")
        // Empty icon: the Dock keeps the one from the app bundle.
        .with_icon(egui::IconData::default())
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([760.0, 460.0])
        .with_active(!checking);
    // Frames do not wait for the display refresh. With waiting they got stuck when leaving full screen
    // and the window froze for a whole second (macOS and CAMetalLayer, wgpu #8309).
    let mut graphics = eframe::egui_wgpu::WgpuConfiguration::default();
    graphics.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    let options = eframe::NativeOptions {
        viewport,
        wgpu_options: graphics,
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let mut builder = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event();
    if checking {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(false);
    }
    let events = builder.build()?;
    if !finder::listen() {
        eprintln!("photos opened from Finder will not be received");
    }
    let mut app = eframe::create_native(
        "Blesk",
        options,
        Box::new(move |cc| {
            kit::setup(&cc.egui_ctx);
            let shot = a.screenshot.map(shot::Shot::new);
            let mut app = App::new(&cc.egui_ctx, set, start, shot);
            if let Some(s) = a.search {
                app.search = s;
            }
            if let Some(n) = a.exit_test {
                app.probe = Some(shot::Probe::new(n));
                app.keep_settings = true;
            }
            app.try_full = a.full;
            finder::wake_with(&cc.egui_ctx);
            app.check_offer(&cc.egui_ctx);
            if a.offer {
                app.set_offer(app::Offer::Ask);
            }
            app.tree.focused = a.tree;
            app.set.similar |= a.similar || a.eyes;
            app.set.eyes |= a.eyes;
            app.set.content |= a.content || a.best;
            if a.best {
                app.filter = app::Filter::Best;
            }
            if a.hazy {
                app.filter = app::Filter::Hazy;
            }
            app.demo_compare = a.compare;
            app.demo_stars = checking && a.stars;
            app.demo_pick = checking && a.pick;
            app.help = a.shortcuts;
            if let Some(card) = a.import {
                app.cards = vec![card];
                app.start_import(&cc.egui_ctx);
            }
            if let Some(n) = a.least {
                app.stars = rating::Stars::AtLeast(n);
            }
            app.demo_window = a.window;
            app.demo_edit = a.edit;
            app.demo_menu = a.menu;
            app.demo = a.photo.map(|i| (i, a.strip, a.zoom));
            Ok(Box::new(app))
        }),
        &events,
    );
    events.run_app(&mut app)?;
    Ok(())
}
