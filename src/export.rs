//! Export: finished copies of one or many photos in the size, format and place a person chooses.
//! Originals are never touched and nothing existing is overwritten.

use crate::app::App;
use crate::decode;
use crate::detail::{self, Fine};
use crate::edit::{Base, Look};
use crate::embed;
use crate::film;
use crate::kit::{self, WEAK};
use crate::lang::{self, mark, tr, trf};
use crate::mac::{self, Pixels, Way};
use crate::retouch;
use crate::scan::Item;
use crate::settings::{self, Settings};
use crate::xmp::{DC, Doc};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Jpeg,
    Heic,
    Png,
    Tiff,
}

impl Format {
    /// Code in the settings, name, extension, type for macOS.
    const ALL: [(Format, &'static str, &'static str, &'static str); 4] = [
        (Format::Jpeg, "JPEG", "jpg", "public.jpeg"),
        (Format::Heic, "HEIC", "heic", "public.heic"),
        (Format::Png, "PNG", "png", "public.png"),
        (Format::Tiff, "TIFF", "tif", "public.tiff"),
    ];

    fn row(self) -> &'static (Format, &'static str, &'static str, &'static str) {
        Self::ALL.iter().find(|f| f.0 == self).unwrap_or(&Self::ALL[0])
    }

    fn lossy(self) -> bool {
        matches!(self, Format::Jpeg | Format::Heic)
    }
}

/// Everything the window asks about; it stays for the next time.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub format: Format,
    pub quality: f32,
    /// The longer side in pixels; zero keeps the full size.
    pub long: u32,
    pub sharpen: bool,
    pub srgb: bool,
    /// Shooting data and keywords.
    pub data: bool,
    pub place: bool,
    /// `None` is next to the original.
    pub folder: Option<PathBuf>,
    pub marked: bool,
    pub text: String,
    /// Index in `CORNERS`.
    pub corner: usize,
    pub size: f32,
    pub strength: f32,
    pub reveal: bool,
}

const CORNERS: [(&str, [f32; 2]); 5] = [
    (mark("Bottom right"), [1.0, 0.0]),
    (mark("Bottom left"), [0.0, 0.0]),
    (mark("Top right"), [1.0, 1.0]),
    (mark("Top left"), [0.0, 1.0]),
    (mark("In the middle"), [0.5, 0.5]),
];

const SIZES: [u32; 5] = [0, 3840, 2560, 2048, 1200];

impl Default for Recipe {
    fn default() -> Self {
        Self {
            format: Format::Jpeg,
            quality: 0.92,
            long: 0,
            sharpen: true,
            srgb: false,
            data: true,
            place: true,
            folder: None,
            marked: false,
            text: String::new(),
            corner: 0,
            size: 0.022,
            strength: 0.7,
            reveal: false,
        }
    }
}

impl Recipe {
    /// One line in the settings; texts that may hold anything are last and separated by a tab.
    pub fn line(&self) -> String {
        let flags: String = [self.sharpen, self.srgb, self.data, self.place, self.marked, self.reveal].map(|f| if f { '1' } else { '0' }).iter().collect();
        let clean = |t: &str| t.replace(['\t', '\n', '\r'], " ");
        let folder = self.folder.as_deref().and_then(Path::to_str).filter(|t| !t.contains(['\t', '\n'])).unwrap_or_default();
        format!(
            "{}\t{}\t{}\t{flags}\t{}\t{}\t{}\t{}\t{folder}",
            self.format.row().1, self.quality, self.long, self.corner, self.size, self.strength, clean(&self.text)
        )
    }

    pub fn from_line(t: &str) -> Option<Self> {
        let p: Vec<&str> = t.split('\t').collect();
        let [format, quality, long, flags, corner, size, strength, text, folder] = p[..] else { return None };
        let on = |n: usize| flags.as_bytes().get(n) == Some(&b'1');
        let num = |t: &str| t.parse::<f32>().ok().filter(|v| v.is_finite());
        Some(Self {
            format: Format::ALL.iter().find(|f| f.1 == format)?.0,
            quality: num(quality)?.clamp(0.3, 1.0),
            long: long.parse().ok().filter(|l| *l == 0 || (16..=50_000).contains(l))?,
            sharpen: on(0),
            srgb: on(1),
            data: on(2),
            place: on(3),
            marked: on(4),
            reveal: on(5),
            corner: corner.parse().ok().filter(|c| *c < CORNERS.len())?,
            size: num(size)?.clamp(0.008, 0.1),
            strength: num(strength)?.clamp(0.1, 1.0),
            text: text.to_owned(),
            folder: Some(folder).filter(|f| !f.is_empty()).map(PathBuf::from),
        })
    }
}

/// The edited photo in the final size, in Display P3.
fn picture(item: &Item, look: &Look, r: &Recipe) -> Option<Pixels> {
    let mut d = decode::full_p3(item)?;
    let facts = settings::facts(item, true);
    retouch::apply(&mut d, facts.orientation, &look.spots, settings::salt(item));
    let mut d = detail::apply(&d, &look.fine, 1.0).unwrap_or(d);
    if let Some(m) = &look.camera {
        film::repaint(&mut d, m);
    }
    let mut out = Base::new(d, facts).render(look);
    let [w, h] = out.size;
    let long = w.max(h);
    let to = r.long as usize;
    if to > 0 && to < long {
        let side = |n: usize| ((n * to) as f64 / long as f64).round().max(1.0) as usize;
        out = mac::resized(&out, [side(w), side(h)])?;
        if r.sharpen {
            // Reducing takes a bit of crispness, this returns it.
            let fine = Fine { sharp: 0.18, radius: 0.5, ..Fine::default() };
            out = detail::apply(&out, &fine, 1.0).unwrap_or(out);
        }
    }
    let text = r.text.trim();
    if r.marked && !text.is_empty() && !mac::write_text(&mut out, text, CORNERS[r.corner].1, r.size, r.strength) {
        return None;
    }
    Some(out)
}

/// Keywords and the description go into the copy too.
fn describe(file: &Path, s: &Settings) -> Option<()> {
    if s.words.is_empty() && s.caption.is_empty() {
        return None;
    }
    let old = std::fs::read(file).ok()?;
    let mut d = embed::find(&old[..]).filter(|f| !f.broken)?.doc.unwrap_or_else(Doc::blank);
    d.set_list(DC, "subject", "Bag", &s.words);
    if !s.caption.is_empty() {
        d.set_list(DC, "description", "Alt", std::slice::from_ref(&s.caption));
    }
    let (new, _) = embed::put(&old, &d, None)?;
    std::fs::write(file, new).ok()
}

/// Makes one finished copy. The look is what the photo has right now, saved or not.
pub fn export(item: &Item, look: &Look, r: &Recipe) -> Result<PathBuf, String> {
    let out = picture(item, look, r).ok_or(tr("The photo couldn't be read."))?;
    let home = item.path.parent().ok_or(tr("Unknown folder."))?;
    let dir = r.folder.as_deref().unwrap_or(home);
    let stem = item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    // Next to the original the same name would look like a pair of RAW and JPG.
    let same = std::fs::canonicalize(dir).ok() == std::fs::canonicalize(home).ok();
    let name = if same { trf("{} edited", &[&stem]) } else { stem.clone() };
    let &(_, _, ext, kind) = r.format.row();
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".blesk-{}-{n}-{stem}.{ext}", std::process::id()));
    let way = Way { kind, quality: r.quality as f64, srgb: r.srgb, data: r.data, place: r.place };
    let saved = mac::save_as(&out, &item.path, &tmp, &way);
    if saved && r.data && embed::holds(ext) {
        describe(&tmp, &settings::of(item));
    }
    let done = if saved { place(&tmp, dir, &name, ext) } else { None };
    done.ok_or_else(|| {
        let _ = std::fs::remove_file(&tmp);
        tr("The copy couldn't be saved. Can this folder be written to?").to_owned()
    })
}

/// Finds a free name; never overwrites anything existing.
fn place(tmp: &Path, dir: &Path, name: &str, ext: &str) -> Option<PathBuf> {
    // Several copies are made at once and two may want the same name.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for n in 1..10_000 {
        let more = if n == 1 { String::new() } else { format!(" {n}") };
        let to = dir.join(format!("{name}{more}.{ext}"));
        if to.symlink_metadata().is_err() {
            return std::fs::rename(tmp, &to).is_ok().then_some(to);
        }
    }
    None
}

// ---------------------------------------------------------------- window

/// Photos waiting in the window; the editor adds the look that is not saved yet.
pub struct Ask {
    items: Vec<Arc<Item>>,
    look: Option<Look>,
}

pub struct Run {
    all: usize,
    done: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

pub struct Report {
    pub made: Vec<PathBuf>,
    failed: Vec<String>,
    stopped: bool,
    reveal: bool,
}

impl App {
    pub fn ask_export(&mut self, mut items: Vec<Arc<Item>>, look: Option<Look>) {
        items.retain(|i| i.kind != decode::Kind::Video);
        if self.exporting.is_some() {
            self.say(tr("One export is still running"));
        } else if !items.is_empty() {
            self.export_ask = Some(Ask { items, look });
        }
    }

    pub fn export_windows(&mut self, ctx: &egui::Context) {
        self.export_progress(ctx);
        let Some(ask) = self.export_ask.take() else { return };
        let (mut go, mut stop) = (false, false);
        let r = &mut self.set.export;
        let modal = egui::Modal::new(egui::Id::unique("export")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
            ui.set_width(480.0);
            let title = match &ask.items[..] {
                [one] => trf("Export {}", &[&one.name]),
                many => trf("Export: {}", &[&lang::count(many.len(), "photo|photos")]),
            };
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.add_space(8.0);
            let weak = |t: &str| egui::RichText::new(t.to_owned()).color(WEAK);
            egui::Grid::new("export-form").num_columns(2).spacing([14.0, 9.0]).show(ui, |ui| {
                ui.label(weak(tr("Format")));
                ui.horizontal(|ui| {
                    for (f, name, ..) in Format::ALL {
                        ui.selectable_value(&mut r.format, f, name);
                    }
                });
                ui.end_row();

                if r.format.lossy() {
                    ui.label(weak(tr("Quality")));
                    let mut q = (r.quality * 100.0).round();
                    if ui.add(egui::Slider::new(&mut q, 30.0..=100.0).step_by(1.0).suffix(lang::percent())).changed() {
                        r.quality = q / 100.0;
                    }
                    ui.end_row();
                }

                ui.label(weak(tr("Size")));
                ui.horizontal(|ui| {
                    let name = |l: u32| if l == 0 { tr("Full size").to_owned() } else { format!("{l} px") };
                    egui::ComboBox::from_id_salt("export-size").selected_text(name(r.long)).width(110.0).show_ui(ui, |ui| {
                        for l in SIZES {
                            ui.selectable_value(&mut r.long, l, name(l));
                        }
                    });
                    if r.long > 0 {
                        ui.add(egui::DragValue::new(&mut r.long).range(16..=50_000).suffix(" px"));
                        ui.label(weak(tr("longer side")));
                    }
                });
                ui.end_row();
                if r.long > 0 {
                    ui.label("");
                    ui.checkbox(&mut r.sharpen, tr("Sharpen after reducing"));
                    ui.end_row();
                }

                ui.label(weak(tr("To")));
                ui.horizontal(|ui| {
                    if ui.selectable_label(r.folder.is_none(), tr("Next to the original")).clicked() {
                        r.folder = None;
                    }
                    if ui.selectable_label(r.folder.is_some(), tr("Other folder…")).clicked()
                        && let Some(p) = mac::choose_folder(r.folder.as_deref())
                    {
                        r.folder = Some(p);
                    }
                });
                ui.end_row();
                if let Some(f) = &r.folder {
                    ui.label("");
                    ui.add(egui::Label::new(weak(&crate::import::short(f))).truncate());
                    ui.end_row();
                }

                ui.checkbox(&mut r.marked, tr("Watermark"));
                ui.add_enabled(r.marked, egui::TextEdit::singleline(&mut r.text).hint_text(tr("For example © your name")).desired_width(300.0));
                ui.end_row();
                if r.marked {
                    ui.label("");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("export-corner").selected_text(tr(CORNERS[r.corner].0)).width(110.0).show_ui(ui, |ui| {
                            for (n, (name, _)) in CORNERS.iter().enumerate() {
                                ui.selectable_value(&mut r.corner, n, tr(name));
                            }
                        });
                        ui.spacing_mut().slider_width = 60.0;
                        ui.add(egui::Slider::new(&mut r.size, 0.008..=0.1).show_value(false).logarithmic(true)).on_hover_text(tr("Size"));
                        ui.add(egui::Slider::new(&mut r.strength, 0.1..=1.0).show_value(false)).on_hover_text(tr("Strength"));
                    });
                    ui.end_row();
                }

                ui.label(weak(tr("Details")));
                ui.vertical(|ui| {
                    ui.checkbox(&mut r.data, tr("Camera, date, keywords and description"));
                    ui.add_enabled(r.data, egui::Checkbox::new(&mut r.place, tr("The place where the photo was taken")));
                    ui.checkbox(&mut r.srgb, tr("Colors for older screens and programs (sRGB)"));
                    ui.checkbox(&mut r.reveal, tr("Show in Finder when finished"));
                });
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.label(weak(tr("Originals stay as they are and no file is overwritten.")).size(12.0));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go = ui.button(tr("Export")).clicked();
                stop = ui.button(tr("Cancel")).clicked();
            });
            go |= !ctx.text_edit_focused() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if go {
            self.begin_export(ctx, ask);
        } else if !stop && !modal.should_close() {
            self.export_ask = Some(ask);
        }
    }

    fn begin_export(&mut self, ctx: &egui::Context, ask: Ask) {
        let run = Run { all: ask.items.len(), done: Arc::default(), stop: Arc::default() };
        let (done, stop, r, repaint) = (run.done.clone(), run.stop.clone(), self.set.export.clone(), ctx.clone());
        self.exporting = Some(run);
        self.in_background(ctx, move || {
            let made = kit::spread(&ask.items, |i| {
                if stop.load(Ordering::Relaxed) {
                    return None;
                }
                let look = ask.look.clone().unwrap_or_else(|| settings::of(i).look.clone());
                let made = std::panic::catch_unwind(|| export(i, &look, &r)).unwrap_or_else(|_| Err(tr("Saving failed.").into()));
                done.fetch_add(1, Ordering::Relaxed);
                repaint.request_repaint();
                Some(made.map_err(|t| format!("{}: {t}", i.name)))
            });
            let mut out = Report { made: Vec::new(), failed: Vec::new(), stopped: made.iter().any(Option::is_none), reveal: r.reveal };
            for m in made.into_iter().flatten() {
                match m {
                    Ok(p) => out.made.push(p),
                    Err(t) => out.failed.push(t),
                }
            }
            crate::actions::Outcome::Exported(out)
        });
    }

    pub fn exported(&mut self, r: Report) {
        self.exporting = None;
        let count = lang::count(r.made.len(), "photo|photos");
        self.say(match (&r.made[..], &r.failed[..]) {
            (_, [first, ..]) if r.failed.len() > 1 => trf("Exported: {}, failed: {} ({})", &[&count, &r.failed.len(), first]),
            (_, [one]) => one.clone(),
            _ if r.stopped => trf("Export stopped, finished: {}", &[&count]),
            ([one], _) => trf("Saved as {}", &[&one.file_name().unwrap_or_default().to_string_lossy()]),
            _ => trf("Exported: {}", &[&count]),
        });
        if r.reveal && let Some(p) = r.made.first() {
            let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
        }
        if r.made.iter().any(|p| p.parent() == Some(self.folder.as_path())) || (self.deep && !r.made.is_empty()) {
            self.rescan();
        }
    }

    fn export_progress(&mut self, ctx: &egui::Context) {
        let Some(run) = &self.exporting else { return };
        let done = run.done.load(Ordering::Relaxed);
        egui::Area::new(egui::Id::unique("exporting")).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -44.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(250.0);
                ui.label(trf("Exporting {} of {}…", &[&(done + 1).min(run.all), &run.all]));
                ui.add(egui::ProgressBar::new(done as f32 / run.all.max(1) as f32).desired_height(6.0));
                let stopping = run.stop.load(Ordering::Relaxed);
                if ui.add_enabled(!stopping, egui::Button::new(tr("Stop")).small()).clicked() {
                    run.stop.store(true, Ordering::Relaxed);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("blesk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(dir: &Path, name: &str) -> Item {
        let to = dir.join(name);
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/Landscape 04.jpg"), &to).unwrap();
        let size = std::fs::metadata(&to).unwrap().len();
        let at = scan::seconds(std::fs::metadata(&to).unwrap().modified());
        scan::make_item(to, size, 1, at, 1, false).unwrap()
    }

    #[test]
    fn edited_copy_is_saved_beside() {
        let dir = folder("copy");
        let item = sample(&dir, "Photo.jpg");
        let before = std::fs::read(&item.path).unwrap();
        let mut look = Look { exposure: 0.5, ..Look::default() };
        look.shape.orientation = 6;
        let r = Recipe::default();
        let (one, two) = (export(&item, &look, &r).unwrap(), export(&item, &look, &r).unwrap());
        assert!(one.ends_with("Photo edited.jpg") && two.ends_with("Photo edited 2.jpg"));
        assert_eq!(std::fs::read(&item.path).unwrap(), before);
        let info = |p: &Path| mac::Source::from_path(p).unwrap().info();
        let (a, b) = (info(&item.path), info(&one));
        assert_eq!((b.size, b.orientation), ([a.size[1], a.size[0]], 1));
        assert_eq!((a.taken, a.camera), (b.taken, b.camera));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "a temporary file was left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_formats_and_sizes() {
        let dir = folder("formats");
        let to = dir.join("out");
        std::fs::create_dir_all(&to).unwrap();
        let item = sample(&dir, "Photo.jpg");
        for (f, _, ext, _) in Format::ALL {
            let r = Recipe { format: f, long: 300, folder: Some(to.clone()), srgb: f == Format::Png, ..Recipe::default() };
            let p = export(&item, &Look::default(), &r).unwrap();
            assert!(p.ends_with(format!("Photo.{ext}")), "{p:?}");
            let size = mac::Source::from_path(&p).unwrap().info().size;
            assert_eq!(size[0].max(size[1]), 300, "{ext}");
        }
        // Many at once with the same name all get a place of their own.
        let same = vec![0; 8];
        let r = Recipe { long: 64, folder: Some(to.clone()), ..Recipe::default() };
        let all = kit::spread(&same, |_| export(&item, &Look::default(), &r).unwrap());
        assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), 8);
        let gone = Recipe { folder: Some(dir.join("missing")), ..Recipe::default() };
        assert!(export(&item, &Look::default(), &gone).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watermark_is_only_in_its_corner() {
        let dir = folder("watermark");
        let item = sample(&dir, "Photo.jpg");
        let plain = Recipe { long: 600, ..Recipe::default() };
        let marked = Recipe { marked: true, text: "© Žofia".into(), size: 0.05, strength: 1.0, ..plain.clone() };
        let (a, b) = (picture(&item, &Look::default(), &plain).unwrap(), picture(&item, &Look::default(), &marked).unwrap());
        let [w, h] = a.size;
        let changed = |x: std::ops::Range<usize>, y: std::ops::Range<usize>| y.flat_map(|y| x.clone().map(move |x| y * w + x)).filter(|i| a.px[*i] != b.px[*i]).count();
        assert!(changed(w / 2..w, h * 3 / 4..h) > 100);
        assert_eq!(changed(0..w, 0..h / 2) + changed(0..w / 2, 0..h), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recipe_survives_the_settings() {
        let r = Recipe { format: Format::Heic, long: 1234, text: "a=b © c".into(), folder: Some("/x y/z".into()), marked: true, corner: 3, ..Recipe::default() };
        assert_eq!(Recipe::from_line(&r.line()), Some(r));
        assert_eq!(Recipe::from_line(&Recipe::default().line()), Some(Recipe::default()));
        assert_eq!(Recipe::from_line("nonsense"), None);
    }

    /// To look at: `RAWS=<folder> OUT=<folder> cargo test --release finished_looks -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn finished_looks() {
        let get = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let out = get("OUT");
        for i in scan::list(&get("RAWS")).unwrap().items {
            let d = decode::system(&i, 1400, None, &|| true).unwrap();
            let base = crate::edit::Base::new(d.px, crate::edit::Facts { orientation: d.turn, ..Default::default() });
            let save = |n: &str, l: &Look| assert!(mac::save_edited(&base.render(l).shrunk(900), &i.path, &out.join(format!("{}-{n}.jpg", i.name))));
            let plain = Look::default();
            save("1", &plain);
            let auto = crate::editor::auto_look(&i, &plain).unwrap();
            save("2", &auto);
            let s = crate::upright::upright(base.pixels(), d.turn, &plain.shape, base.size());
            println!("{}: ev {:.2} hi {:.2} sh {:.2} wh {:.2} bl {:.2}; {:?}", i.name, auto.exposure, auto.highlights, auto.shadows, auto.whites, auto.blacks, s);
            save("3", &Look { shape: s.unwrap_or(plain.shape), ..plain.clone() });
            let r = Recipe { long: 1200, marked: true, text: "© Blesk".into(), folder: Some(out.clone()), ..Recipe::default() };
            export(&i, &auto, &r).unwrap();
        }
    }

    /// Colors of the camera and a film look must be the same in thumbnails, when viewing and in exported photos.
    /// `RAWS=<folder> OUT=<folder> cargo test --release same_everywhere -- --ignored --nocapture`; works on copies.
    #[test]
    #[ignore]
    fn same_everywhere() {
        let get = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let out = get("OUT");
        let films = crate::presets::folder().unwrap();
        std::fs::create_dir_all(&films).unwrap();
        // A half darker and reddish look.
        std::fs::write(films.join("Test red.cube"), "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 .7 0\n1 .7 0\n0 0 .5\n1 0 .5\n0 .7 .5\n1 .7 .5\n").unwrap();
        let red = crate::film::Film { name: "Test red".into(), strength: 0.5 };
        for from in scan::list(&get("RAWS")).unwrap().items.iter().filter(|i| i.kind == decode::Kind::Raw) {
            let camera = crate::film::camera(from).map(Arc::new);
            for (n, look) in [
                ("plain", Look { exposure: 0.01, ..Look::default() }),
                ("camera", Look { camera: camera.clone(), ..Look::default() }),
                ("film", Look { film: Some(red.clone()), ..Look::default() }),
                ("both", Look { camera, film: Some(red.clone()), exposure: 0.3, ..Look::default() }),
            ] {
                let d = out.join(n);
                std::fs::create_dir_all(&d).unwrap();
                std::fs::copy(&from.path, d.join(&from.name)).unwrap();
                let i = scan::list(&d).unwrap().items.iter().find(|i| i.name == from.name).unwrap().clone();
                let i = settings::save(&i, &settings::Change { look: Some(look.clone()), stars: None, label: None, versions: None, words: None, caption: None, age: 0 }).unwrap();
                let s = settings::of(&i);
                assert_eq!((&s.look.camera, &s.look.film), (&look.camera, &look.film));
                let small = |p: &Pixels| p.shrunk(120);
                let (thumb, _) = crate::thumbs::make(&i, crate::thumbs::Tier::Large, None, true, &|| true).unwrap();
                let seen = settings::dress(&i, &s, decode::system(&i, 1400, None, &|| true).unwrap()).px;
                let r = Recipe { long: 1400, sharpen: false, srgb: false, folder: Some(d.clone()), ..Recipe::default() };
                let made = export(&i, &s.look, &r).unwrap();
                let made = scan::list(&d).unwrap().items.iter().find(|i| i.path == made).unwrap().clone();
                let made = decode::system(&made, 1400, None, &|| true).unwrap().px;
                let far = |a: &Pixels, b: &Pixels| {
                    let (a, b) = (small(a), small(b));
                    // Rounding may take one row away.
                    let [w, h] = std::array::from_fn(|k| a.size[k].min(b.size[k]));
                    assert!((0..2).all(|k| a.size[k].abs_diff(b.size[k]) <= 1), "{:?} {:?}", a.size, b.size);
                    let at = |p: &Pixels, x: usize, y: usize| p.px[y * p.size[0] + x].to_array();
                    let sum: u32 = (0..w * h).flat_map(|i| (0..3).map(move |k| (i % w, i / w, k))).map(|(x, y, k)| at(&a, x, y)[k].abs_diff(at(&b, x, y)[k]) as u32).sum();
                    format!("{:.2}", sum as f32 / (w * h * 3) as f32)
                };
                println!("{} {n}: viewing to export {}, to thumbnail {}", i.name, far(&seen, &made), far(&seen, &thumb));
            }
        }
    }
}
