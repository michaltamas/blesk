//! What can be done with a photo from the right-click menu and with shortcuts.

use crate::lang::{self, mark, tr, trf};
use crate::app::{App, Sort};
use crate::kit::{self, TEXT};
use crate::pick::{Gone, Step, rename_set};
use crate::rating::{Flag, Mark, Stars};
use crate::decode::Kind;
use crate::edit::Look;
use crate::scan::{self, Item};
use crate::settings::{self, Change};
use crate::viewer::Viewer;
use eframe::egui::{self, Align2, Color32, Event, Key, Modifiers, vec2};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Outcome {
    /// Photos before and after; `true` when it can be taken back.
    Renamed(Vec<(Arc<Item>, Arc<Item>)>, bool),
    /// The settings are written next to the photo or into it.
    Written { old: Arc<Item>, new: Result<Arc<Item>, String>, stars: Option<u8>, label: Option<u8>, age: u64 },
    Trashed(Cleared),
    /// Files returned from the Trash, their flags and how many could not be returned.
    Restored(Vec<Gone>, Vec<(PathBuf, Flag)>, usize),
    Exported(crate::export::Report),
    Cards(Vec<PathBuf>),
    Grouped(u64, std::collections::HashMap<u64, crate::similar::Place>),
    /// Estimated sharpness of a photo.
    Measured(u64, crate::similar::Seen),
    /// The picture with marks and which photo it is for.
    Marked((u64, u64, crate::compare::Marked), Option<crate::mac::Pixels>),
    Surveyed(PathBuf, Result<crate::import::Survey, String>),
    Imported(Result<crate::import::Report, String>),
    Said(String),
    /// Edits made for several photos at once.
    Looks(Vec<(Arc<Item>, Look)>, String),
}

/// How deleting ended.
#[derive(Default)]
pub struct Cleared {
    /// Every file that is no longer in its place, settings files too.
    gone: Vec<Gone>,
    /// Something was deleted permanently.
    forever: bool,
    /// The disk has no Trash for these, ask about deleting permanently.
    left: Vec<Arc<Item>>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum First {
    None,
    Turn(bool),
    Flip(bool),
    Crop,
}

pub enum Act {
    Open,
    Step(isize),
    Slides,
    Strip,
    Info,
    Zoom(Zoom),
    Copy,
    Edit(First),
    Rename,
    OpenWith(PathBuf),
    Wallpaper,
    Trash,
    Undo,
    Flag(Flag),
    /// Copies and pastes edits between photos.
    CopyLook,
    PasteLook,
    Export,
    Words,
    Wear(Arc<crate::presets::Preset>),
    AutoLight,
    AutoWhite,
    /// Colors of the camera's own JPEG.
    CameraColors,
    /// Keeps zoom between photos.
    Hold,
    /// Photos side by side.
    Compare,
    Mark(crate::compare::Marked),
    Help,
    Reveal,
    Rate(u8),
    Label(u8),
    Sort(Sort),
    Filter(Stars),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Zoom {
    Fit,
    Fill,
    Exact,
}

pub struct Rename {
    item: Arc<Item>,
    /// The photo and the JPG hidden behind it.
    files: Vec<Arc<Item>>,
    /// More photos at once: the text is a pattern.
    many: Vec<Arc<Item>>,
    /// Name without the extension; the extension does not change.
    text: String,
    fresh: bool,
}

/// New names by a pattern. Files of one shot (RAW and JPG) get the same number and stay a pair.
fn names_by(pattern: &str, list: &[(Arc<Item>, Option<String>)]) -> Result<Vec<(Arc<Item>, String)>, &'static str> {
    let mut numbers: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    let key = |i: &Item| i.path.with_extension("");
    for (i, _) in list {
        let next = numbers.len() + 1;
        numbers.entry(key(i)).or_insert(next);
    }
    let width = numbers.len().to_string().len().max(3);
    let mut used = HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for (i, taken) in list {
        // "2024:05:01 12:33:10"
        let digits: Vec<u32> = taken.iter().flat_map(|t| t.split([':', ' ', '.'])).filter_map(|p| p.parse().ok()).collect();
        let [y, mo, d, h, mi, s] = match digits[..] {
            [y, mo, d, h, mi, s, ..] if y > 1980 => [y, mo, d, h, mi, s],
            _ => kit::local_time(i.modified).map_or([0; 6], |[y, mo, d, h, mi]| [y, mo, d, h, mi, 0]),
        };
        let stem = i.name.rsplit_once('.').map_or(i.name.as_str(), |x| x.0);
        let text = pattern
            .replace("{date}", &format!("{y:04}-{mo:02}-{d:02}"))
            .replace("{time}", &format!("{h:02}{mi:02}{s:02}"))
            .replace("{n}", &format!("{:0width$}", numbers[&key(i)]))
            // The old name goes last, it could contain a mark itself.
            .replace("{name}", stem);
        let name = new_name(&i.name, &text)?;
        if !used.insert(i.path.with_file_name(&name).to_string_lossy().to_lowercase()) {
            return Err(tr("Two photos would have the same name. Add {n}, the number."));
        }
        out.push((i.clone(), name));
    }
    Ok(out)
}

/// Checks the new name and adds the extension.
fn new_name(old: &str, text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err(tr("The name can't be empty."));
    }
    if text.contains(['/', ':', '\0']) || text.starts_with('.') {
        return Err(tr("The name can't contain / or : and can't start with a dot."));
    }
    let ext = old.rsplit_once('.').map_or("", |x| x.1);
    Ok(format!("{text}.{ext}"))
}

/// Would renaming `from` to `to` overwrite another file? A change of letter case alone is the same file
/// on a Mac, that one is fine. Diacritics are not: "Západ" and "Zapad" are two photos.
fn occupied(from: &Path, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(there) = to.symlink_metadata() else { return false };
    let name = |p: &Path| p.file_name().map(|n| scan::display_name(&n.to_string_lossy()).to_lowercase());
    let same = name(from) == name(to)
        && from.symlink_metadata().is_ok_and(|m| (m.dev(), m.ino()) == (there.dev(), there.ino()));
    !same
}

pub fn rename_file(item: &Item, name: &str) -> Result<Item, String> {
    let to = item.path.with_file_name(name);
    let side = item.side.as_ref().map(|s| (s.path.clone(), to.with_extension("xmp")));
    if occupied(&item.path, &to) {
        return Err(trf("The file {} already exists, nothing was renamed.", &[&name]));
    }
    if let Some((_, s)) = side.as_ref().filter(|(from, to)| occupied(from, to)) {
        let name = s.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Err(trf("The file {} already exists, nothing was renamed.", &[&name]));
    }
    std::fs::rename(&item.path, &to).map_err(|_| tr("The photo couldn't be renamed.").to_owned())?;
    let made = scan::make_item(to, item.size, item.created, item.modified, item.added, item.remote);
    let mut new = made.ok_or(tr("The photo couldn't be renamed."))?;
    crate::history::moved(&item.path, &new.path);
    // The settings file must go with the photo, otherwise it would lose its edits.
    if let Some((from, to)) = side {
        let _ = std::fs::rename(from, &to);
        new.side = std::fs::metadata(&to).ok().map(|m| scan::Side::new(to, scan::seconds(m.modified()), m.len()));
    }
    Ok(new)
}

/// Everything to delete with a photo: the photo itself and its settings file.
fn belongings(i: &Item) -> Vec<PathBuf> {
    let mut all = vec![i.path.clone()];
    let side = i.path.with_extension("xmp");
    if let Some(s) = &i.side {
        all.push(s.path.clone());
    } else if i.kind == Kind::Raw && !crate::embed::holds(&i.ext) && side.symlink_metadata().is_ok() {
        // The settings may have appeared only after the folder was read. A DNG has them inside,
        // so an .xmp next to it belongs to another RAW with the same name.
        all.push(side);
    }
    all
}

/// Deletes the photo permanently. The settings go only after it, so that an error does not cost them.
fn erase(i: &Item) -> Result<(), String> {
    let all = belongings(i);
    std::fs::remove_file(&all[0]).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => tr("The photo is no longer on the disk.").to_owned(),
        std::io::ErrorKind::PermissionDenied => tr("The photo couldn't be deleted, you don't have permission on this disk.").to_owned(),
        _ => tr("The photo couldn't be deleted. Is the disk connected?").to_owned(),
    })?;
    for s in &all[1..] {
        let _ = std::fs::remove_file(s);
    }
    Ok(())
}

/// Moves photos to the Trash; what cannot go there is deleted only when the person agreed (`sure`).
fn discard(items: Vec<Arc<Item>>, sure: bool) -> Cleared {
    let mut out = Cleared::default();
    for i in items {
        let all = belongings(&i);
        if let Some(to) = crate::mac::trash(&all[0]) {
            out.gone.push((all[0].clone(), to));
            out.gone.extend(all[1..].iter().filter_map(|s| Some((s.clone(), crate::mac::trash(s)?))));
        } else if i.path.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            out.error = Some(tr("The photo is no longer on the disk.").to_owned());
        } else if sure && i.remote {
            // Disks in this computer have a Trash, a failure there means something else.
            out.erase(&i);
        } else {
            out.left.push(i);
        }
    }
    out
}

impl Cleared {
    fn erase(&mut self, i: &Item) {
        let all = belongings(i);
        match erase(i) {
            Ok(()) => {
                self.forever = true;
                self.gone.extend(all.into_iter().map(|p| (p, None)));
            }
            Err(t) => self.error = Some(t),
        }
    }
}

/// Does the network disk have its own recycle bin where it keeps deleted files?
fn has_own_bin(path: &std::path::Path) -> bool {
    path.ancestors().any(|d| d.join("#recycle").is_dir())
}

/// Edits that make sense on another photo too: without crop, layers and repairs.
pub fn portable(l: &Look) -> Look {
    Look { shape: Default::default(), locals: Arc::default(), spots: Arc::default(), camera: None, ..l.clone() }
}

/// Pastes the copied edits; the photo keeps its own crop, layers and repairs.
pub fn pasted(from: &Look, onto: &Look, raw: bool) -> Look {
    let mut l = Look { shape: onto.shape, locals: onto.locals.clone(), spots: onto.spots.clone(), camera: onto.camera.clone(), ..from.clone() };
    if !raw {
        l.white = None;
    }
    l
}

/// Looks that go on any number of photos right from the menu.
fn quick_looks(ui: &mut egui::Ui, a: &mut Option<Act>) {
    row(ui, a, tr("Adjust light automatically"), "", Act::AutoLight);
    row(ui, a, tr("Balance white automatically"), "", Act::AutoWhite);
    row(ui, a, tr("Colors from the camera"), "", Act::CameraColors);
    ui.menu_button(tr("Presets"), |ui| {
        let ctx = ui.ctx().clone();
        let all = crate::presets::all(move || ctx.request_repaint());
        if all.is_empty() {
            ui.label(tr("Presets are saved while editing, in the Looks tab"));
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for p in all.iter() {
                row(ui, a, &p.name, "", Act::Wear(p.clone()));
            }
        });
    });
}

impl App {
    pub fn paste_look(&mut self, items: &[Arc<Item>]) {
        let Some(from) = self.copied.clone() else {
            self.say(tr("First copy the edits from another photo (⇧⌘C)"));
            return;
        };
        for item in items.iter().filter(|i| i.kind != Kind::Video) {
            let now = settings::of(item).look.clone();
            let new = pasted(&from, &now, item.kind == Kind::Raw);
            if new != now {
                self.keep_look(item, new, None, [0, 0], false);
            }
        }
        self.say(if let [_] = items {
            tr("Edits pasted").to_owned()
        } else {
            trf("Edits pasted: {}", &[&lang::count(items.len(), "photo|photos")])
        });
    }

    pub fn copy_look(&mut self, look: &Look) {
        self.copied = Some(portable(look));
        self.say(tr("Edits copied (without crop, layers and repairs)"));
    }

    /// Is a window open that has the keys for itself?
    pub fn asking(&self) -> bool {
        self.renaming.is_some() || self.doomed.is_some() || self.clearing.is_some() || self.help || self.form.is_some() || self.imported.is_some() || self.export_ask.is_some() || self.wording.is_some()
    }

    /// Short message at the bottom of the window.
    pub fn say(&mut self, s: impl Into<String>) {
        self.said = Some((s.into(), Instant::now()));
    }

    pub fn in_background(&self, ctx: &egui::Context, f: impl FnOnce() -> Outcome + Send + 'static) {
        let (tx, ctx) = (self.outcomes.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    pub fn poll_actions(&mut self) {
        while let Ok(o) = self.outcomes.1.try_recv() {
            match o {
                Outcome::Said(s) => self.say(s),
                Outcome::Looks(list, text) => {
                    for (item, look) in list {
                        self.keep_look(&item, look, None, [0, 0], false);
                    }
                    self.say(text);
                }
                Outcome::Exported(r) => self.exported(r),
                Outcome::Grouped(folder, g) => self.grouped(folder, g),
                Outcome::Measured(id, s) => self.measured(id, s),
                Outcome::Marked(key, px) => self.marked_done(key, px),
                Outcome::Cards(c) => self.cards_changed(c),
                Outcome::Surveyed(from, s) => self.surveyed(&from, s),
                Outcome::Imported(r) => self.imported(r),
                Outcome::Trashed(c) => self.cleared(c),
                Outcome::Restored(gone, flags, failed) => self.restored(gone, flags, failed),
                Outcome::Written { old, new, stars, label, age } => self.written(&old, new, [(Mark::Stars, stars), (Mark::Label, label)], age),
                Outcome::Renamed(list, undo) => {
                    if undo {
                        // From the last one, a name may have been freed by the one before it.
                        let back = list.iter().rev().map(|(old, new)| (old.name.clone(), new.path.clone())).collect();
                        self.remember(Step::Rename(back));
                    }
                    for (old, new) in &list {
                        self.swap(old, new);
                    }
                    self.reveal = true;
                    self.refresh();
                    if list.len() > 2 {
                        self.say(trf("Renamed: {}", &[&lang::count(list.len(), "file|files")]));
                    } else if let Some((_, new)) = list.first() {
                        self.say(trf("Renamed to {}", &[&new.name]));
                    }
                }
            }
        }
    }

    fn cleared(&mut self, c: Cleared) {
        if !c.left.is_empty() {
            let bin = has_own_bin(&c.left[0].path);
            self.doomed = Some((c.left, bin));
        }
        if !c.gone.is_empty() {
            let paths: HashSet<&Path> = c.gone.iter().map(|g| g.0.as_path()).collect();
            let all = self.items.len();
            let flags: Vec<_> = self
                .items
                .iter()
                .filter(|i| paths.contains(i.path.as_path()))
                .map(|i| (i.path.clone(), self.ratings.flag(&i.path)))
                .filter(|f| f.1 != Flag::None)
                .collect();
            for (p, _) in &flags {
                self.ratings.set_flag(p, Flag::None);
            }
            let at = self.selected;
            let shown = self.view.len();
            self.items.retain(|i| !paths.contains(i.path.as_path()));
            self.refresh();
            self.keep_near(at);
            // A pair is one photo for the person, but both files go.
            let (files, photos) = (all - self.items.len(), shown.saturating_sub(self.view.len()));
            let back = c.gone.iter().any(|g| g.1.is_some());
            self.say(match (c.forever, files) {
                (true, 0 | 1) => tr("Photo deleted").to_owned(),
                (true, _) => trf("Deleted: {}", &[&lang::count(files, "file|files")]),
                (false, 0 | 1) if back => tr("Photo moved to the Trash (⌘Z returns it)").to_owned(),
                (false, 0 | 1) => tr("Photo moved to the Trash").to_owned(),
                _ if photos > 1 => trf("Moved to the Trash: {} (⌘Z returns them)", &[&lang::count(photos, "photo|photos")]),
                _ => trf("Moved to the Trash: {} (⌘Z returns them)", &[&lang::count(files, "file|files")]),
            });
            if back {
                self.remember(Step::Trash(c.gone, flags));
            }
        }
        if let Some(t) = c.error {
            self.say(t);
        }
    }

    /// After its file changes the photo has a new id; stars and details go with it.
    fn swap(&mut self, old: &Item, new: &Arc<Item>) {
        if old.id != new.id {
            self.unsaved = !self.ratings.set(new, self.ratings.get(old));
            self.ratings.set_mark(Mark::Label, new, self.ratings.label(old));
            if let Some(m) = self.meta.get(&old.id).cloned() {
                self.meta.insert(new.id, m);
            }
        }
        if old.path != new.path {
            let f = self.ratings.flag(&old.path);
            self.ratings.set_flag(&new.path, f);
            self.ratings.set_flag(&old.path, Flag::None);
        }
        if old.id != new.id && let Some(t) = self.texts.remove(&old.id) {
            self.texts.insert(new.id, t);
        }
        if old.id != new.id {
            self.contents.carry(old.id, new.id);
            self.hazy.carry(old.id, new.id);
            if let Some(p) = &mut self.people {
                p.carry(old.id, new.id);
            }
        }
        if let Some(p) = self.prints.remove(&old.id) {
            self.prints.insert(new.id, p);
        }
        if let Some(g) = self.groups.remove(&old.id) {
            self.groups.insert(new.id, g);
        }
        if let Some(s) = self.seen.remove(&old.id) {
            self.seen.insert(new.id, s);
        }
        if self.shut.remove(&old.id) {
            self.shut.insert(new.id);
        }
        if let Some(c) = &mut self.compare {
            c.items.iter_mut().filter(|i| i.id == old.id).for_each(|i| *i = new.clone());
            if let Some(s) = c.seen.remove(&old.id) {
                c.seen.insert(new.id, s);
            }
        }
        if self.picked.remove(&old.id) {
            self.picked.insert(new.id);
        }
        if let Some(j) = self.pairs.remove(&old.id) {
            self.pairs.insert(new.id, j);
        }
        self.pairs.values_mut().filter(|j| j.id == old.id).for_each(|j| *j = new.clone());
        for i in self.items.iter_mut().chain(&mut self.view).filter(|i| i.id == old.id) {
            *i = new.clone();
        }
    }

    /// Saves the edits with the photo; `tex` is the finished picture from the editor.
    pub fn keep_look(&mut self, item: &Arc<Item>, look: Look, tex: Option<egui::TextureHandle>, size: [u32; 2], sharp: bool) {
        self.keep_change(item, Change { look: Some(look), ..Change::default() }, tex, size, sharp);
    }

    pub fn keep_change(&mut self, item: &Arc<Item>, change: Change, tex: Option<egui::TextureHandle>, size: [u32; 2], sharp: bool) {
        let age = settings::expect(item, &change);
        self.thumbs.renew(item.id, age);
        self.loader.put(item, tex, size, sharp, age);
        let stars = Some(self.ratings.get(item)).filter(|s| *s > 0);
        if !self.keep_settings {
            self.saver.send(item, Change { stars, age, ..change });
        }
    }

    fn written(&mut self, old: &Arc<Item>, new: Result<Arc<Item>, String>, marks: [(Mark, Option<u8>); 2], age: u64) {
        match new {
            Ok(new) => {
                self.swap(old, &new);
                self.thumbs.saved(old.id, new.id, new.stamp());
                self.loader.saved(old.id, new.id, new.stamp());
                for (m, s) in marks {
                    // A newer rating may have come while this one was being written.
                    if let Some(s) = s.filter(|s| self.ratings.mark(m, &new) == *s) {
                        self.ratings.written(m, &new, s);
                    }
                }
                settings::settle(&old.path, age);
            }
            Err(t) => {
                settings::settle(&old.path, age);
                if age > 0 {
                    // What is really on the disk is shown again.
                    let now = settings::changed();
                    self.thumbs.renew(old.id, now);
                    self.loader.put(old, None, [0, 0], false, now);
                }
                self.say(t);
            }
        }
    }

    /// After the selected photo disappears, selects the one that took its place.
    pub fn keep_near(&mut self, at: Option<usize>) {
        let total = self.view.len() + self.shown_folders.len();
        if self.selected.is_none() && total > 0 {
            self.selected = at.map(|a| a.min(total - 1));
        }
    }

    /// Right-click menu; `full` is the full screen one.
    pub fn photo_menu(&mut self, ui: &mut egui::Ui, item: &Arc<Item>, full: bool) -> Option<Act> {
        let mut act = None;
        let a = &mut act;
        ui.set_min_width(225.0);
        let many = if full { 1 } else { self.targets(item).len() };
        if many > 1 {
            ui.label(egui::RichText::new(trf("Selected: {}", &[&lang::count(many, "photo|photos")])).weak());
            ui.separator();
            if let Some(n) = kit::star_buttons(ui, self.stars_of(item)) {
                *a = Some(Act::Rate(n));
                ui.close();
            }
            if let Some(n) = kit::label_buttons(ui, self.label_of(item)) {
                *a = Some(Act::Label(n));
                ui.close();
            }
            flag_rows(ui, a);
            row(ui, a, tr("Keywords and description…"), "W", Act::Words);
            ui.separator();
            ui.add_enabled_ui(self.copied.is_some(), |ui| row(ui, a, tr("Paste edits"), "⇧⌘V", Act::PasteLook));
            quick_looks(ui, a);
            ui.separator();
            row(ui, a, tr("Export…"), "⇧⌘E", Act::Export);
            row(ui, a, tr("Copy"), "⌘C", Act::Copy);
            row(ui, a, tr("Compare side by side"), "C", Act::Compare);
            ui.separator();
            row(ui, a, if item.remote { tr("Delete") } else { tr("Move to Trash") }, "⌘⌫", Act::Trash);
            return act;
        }
        if full {
            row(ui, a, tr("Previous"), "←", Act::Step(-1));
            row(ui, a, tr("Next"), "→", Act::Step(1));
            row(ui, a, tr("Slideshow"), "S", Act::Slides);
            row(ui, a, tr("Filmstrip"), "T", Act::Strip);
            ui.separator();
            row(ui, a, tr("Fit to screen"), "", Act::Zoom(Zoom::Fit));
            row(ui, a, tr("Fill the screen"), "", Act::Zoom(Zoom::Fill));
            row(ui, a, tr("Actual size (100%)"), "Z", Act::Zoom(Zoom::Exact));
            let hold = if self.set.hold { tr("Don't keep zoom between photos") } else { tr("Keep zoom between photos") };
            row(ui, a, hold, "K", Act::Hold);
            ui.separator();
            ui.menu_button(tr("Sort"), |ui| {
                for (s, _, label) in Sort::ALL {
                    if ui.selectable_label(self.set.sort == s, tr(label)).clicked() {
                        *a = Some(Act::Sort(s));
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr("Filter"), |ui| {
                let all = [Stars::Any].into_iter().chain((1..=4).map(Stars::AtLeast)).chain((0..=5).map(Stars::Exactly));
                for s in all {
                    if ui.selectable_label(self.stars == s, crate::browser::stars_label(s)).clicked() {
                        *a = Some(Act::Filter(s));
                        ui.close();
                    }
                }
            });
        } else {
            row(ui, a, tr("Open"), "Enter", Act::Open);
        }
        ui.separator();
        if let Some(n) = kit::star_buttons(ui, self.stars_of(item)) {
            *a = Some(Act::Rate(n));
            ui.close();
        }
        if let Some(n) = kit::label_buttons(ui, self.label_of(item)) {
            *a = Some(Act::Label(n));
            ui.close();
        }
        flag_rows(ui, a);
        row(ui, a, tr("Keywords and description…"), "W", Act::Words);
        row(ui, a, tr("Compare side by side"), "C", Act::Compare);
        ui.separator();
        row(ui, a, tr("Edit…"), "E", Act::Edit(First::None));
        ui.menu_button(tr("Rotate and crop"), |ui| {
            row(ui, a, tr("Rotate left"), "", Act::Edit(First::Turn(false)));
            row(ui, a, tr("Rotate right"), "", Act::Edit(First::Turn(true)));
            row(ui, a, tr("Flip horizontally"), "", Act::Edit(First::Flip(true)));
            row(ui, a, tr("Flip vertically"), "", Act::Edit(First::Flip(false)));
            row(ui, a, tr("Crop…"), "", Act::Edit(First::Crop));
        });
        ui.separator();
        row(ui, a, tr("Copy edits"), "⇧⌘C", Act::CopyLook);
        ui.add_enabled_ui(self.copied.is_some(), |ui| row(ui, a, tr("Paste edits"), "⇧⌘V", Act::PasteLook));
        quick_looks(ui, a);
        ui.separator();
        row(ui, a, tr("Export…"), "⇧⌘E", Act::Export);
        row(ui, a, tr("Copy"), "⌘C", Act::Copy);
        row(ui, a, tr("Rename…"), "", Act::Rename);
        ui.menu_button(tr("Open in…"), |ui| {
            if self.openers.0 != item.id {
                self.openers = (item.id, crate::mac::openers(&item.path));
            }
            for app in &self.openers.1 {
                let name = app.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                row(ui, a, &name, "", Act::OpenWith(app.clone()));
            }
            if self.openers.1.is_empty() {
                ui.label(tr("No other application"));
            }
        });
        row(ui, a, tr("Set as desktop picture"), "", Act::Wallpaper);
        row(ui, a, tr("Show in Finder"), "", Act::Reveal);
        ui.separator();
        row(ui, a, if item.remote { tr("Delete") } else { tr("Move to Trash") }, "⌘⌫", Act::Trash);
        if full {
            ui.separator();
            row(ui, a, tr("Photo details"), "I", Act::Info);
            row(ui, a, tr("Mark sharp places and the focus point"), "F", Act::Mark(crate::compare::Marked::Focus));
            row(ui, a, tr("Mark overexposure and black"), "J", Act::Mark(crate::compare::Marked::Lost));
            row(ui, a, tr("Keyboard shortcuts"), "?", Act::Help);
        }
        act
    }

    /// Shortcuts shared by the browser and the full screen.
    pub fn photo_keys(&self, ctx: &egui::Context) -> Option<Act> {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::Backspace) || i.consume_key(Modifiers::COMMAND, Key::Delete) {
                return Some(Act::Trash);
            }
            let both = Modifiers::COMMAND | Modifiers::SHIFT;
            if i.consume_key(both, Key::C) {
                return Some(Act::CopyLook);
            }
            if i.consume_key(both, Key::E) {
                return Some(Act::Export);
            }
            if i.consume_key(both, Key::V) {
                return Some(Act::PasteLook);
            }
            if i.events.iter().any(|e| matches!(e, Event::Copy)) {
                return Some(Act::Copy);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Z) {
                return Some(Act::Undo);
            }
            if i.consume_key(Modifiers::NONE, Key::W) {
                return Some(Act::Words);
            }
            if i.consume_key(Modifiers::NONE, Key::C) {
                return Some(Act::Compare);
            }
            for (k, f) in [(Key::P, Flag::Kept), (Key::X, Flag::Rejected), (Key::U, Flag::None)] {
                if i.consume_key(Modifiers::NONE, k) {
                    return Some(Act::Flag(f));
                }
            }
            if let Some(n) = i.events.iter().rev().find_map(kit::label_event) {
                return Some(Act::Label(n));
            }
            i.consume_key(Modifiers::NONE, Key::E).then_some(Act::Edit(First::None))
        })
    }

    /// Carries out the choice; `v` is the open full screen.
    pub fn perform(&mut self, ctx: &egui::Context, item: &Arc<Item>, act: Act, v: Option<&mut Viewer>) {
        // Full screen works with the photo on screen, the browser with the whole selection.
        let many = if v.is_some() { vec![item.clone()] } else { self.targets(item) };
        match (act, v) {
            (Act::Rate(n), _) => self.rate(&many, n),
            (Act::Label(n), _) => self.label(&many, n),
            (Act::Flag(f), Some(v)) => {
                self.flag(&many, f);
                v.decided(f, self.view.len());
            }
            (Act::Flag(f), None) => {
                let (at, total) = (self.selected, self.view.len() + self.shown_folders.len());
                let id = |a: &Self| a.selected.and_then(|s| a.photo(s)).map(|i| i.id);
                self.flag(&many, f);
                // One decision after another: on to the next photo, unless the filter has already done it.
                if many.len() == 1 && f != Flag::None && id(self) == Some(item.id) && let Some(at) = at {
                    self.choose(Some((at + 1).min(total - 1)), false, false);
                }
                self.reveal = true;
            }
            (Act::Undo, None) => self.undo(ctx),
            (Act::Hold, _) => {
                self.set.hold = !self.set.hold;
                self.say(if self.set.hold { tr("Zoom stays when moving to another photo") } else { tr("Another photo opens whole again") });
            }
            (Act::Help, _) => self.help = true,
            (Act::Compare, None) => self.start_compare(ctx, item),
            (Act::Copy, _) => {
                let paths: Vec<_> = many.iter().map(|i| i.path.clone()).collect();
                self.say(match (crate::mac::copy_files(&paths), many.len()) {
                    (false, _) => tr("Copying failed").to_owned(),
                    (true, 1) => tr("Photo copied").to_owned(),
                    (true, n) => trf("Copied: {}", &[&lang::count(n, "photo|photos")]),
                });
            }
            (Act::Edit(_), _) if item.kind == Kind::Video => self.say(tr("Videos can only be played here, not edited")),
            (Act::Rename, _) => {
                let text = item.name.rsplit_once('.').map_or("", |x| x.0).to_owned();
                let several = many.len() > 1;
                let text = if several { "{date} {n}".to_owned() } else { text };
                let files = self.files(if several { &many } else { std::slice::from_ref(item) });
                self.renaming = Some(Rename { item: item.clone(), files, many: if several { many } else { Vec::new() }, text, fresh: true });
            }
            (Act::Trash, _) => {
                self.discard(ctx, &many);
            }
            (Act::CopyLook, _) => {
                let look = settings::of(item).look.clone();
                self.copy_look(&look);
            }
            (Act::PasteLook, _) => self.paste_look(&many),
            (Act::Wear(p), _) => {
                for i in many.iter().filter(|i| i.kind != Kind::Video) {
                    let now = settings::of(i).look.clone();
                    let new = p.onto(&now, i.kind == Kind::Raw);
                    if new != now {
                        self.keep_look(i, new, None, [0, 0], false);
                    }
                }
                self.say(trf("Preset {} applied", &[&p.name]));
            }
            (Act::Words, _) => self.ask_words(many),
            (Act::Export, _) => self.ask_export(many, None),
            (act @ (Act::AutoLight | Act::AutoWhite), _) => {
                let white = matches!(act, Act::AutoWhite);
                self.say(if white { tr("Balancing white…") } else { tr("Adjusting light…") });
                self.in_background(ctx, move || {
                    let photos: Vec<_> = many.into_iter().filter(|i| i.kind != Kind::Video).collect();
                    let made = crate::kit::spread(&photos, |i| {
                        let old = settings::of(i).look.clone();
                        let new = if white { crate::editor::auto_white(i, &old) } else { crate::editor::auto_look(i, &old) };
                        Some((i.clone(), new?)).filter(|(_, l)| *l != old)
                    });
                    let list: Vec<_> = made.into_iter().flatten().collect();
                    let n = lang::count(list.len(), "photo|photos");
                    let text = if white { trf("White balanced: {}", &[&n]) } else { trf("Light adjusted: {}", &[&n]) };
                    Outcome::Looks(list, text)
                });
            }
            (Act::CameraColors, _) => {
                self.say(tr("Taking colors from the camera…"));
                self.in_background(ctx, move || {
                    let photos: Vec<_> = many.into_iter().filter(|i| i.kind == Kind::Raw).collect();
                    let made = crate::kit::spread(&photos, |i| {
                        let old = settings::of(i).look.clone();
                        let camera = std::panic::catch_unwind(|| crate::film::camera(i)).ok()??;
                        Some((i.clone(), Look { camera: Some(Arc::new(camera)), ..old.clone() })).filter(|(_, l)| *l != old)
                    });
                    let list: Vec<_> = made.into_iter().flatten().collect();
                    let text = trf("Colors from the camera: {}", &[&lang::count(list.len(), "photo|photos")]);
                    Outcome::Looks(list, text)
                });
            }
            (Act::Wallpaper, _) => {
                let ok = crate::mac::set_wallpaper(&item.path);
                self.say(if ok { tr("The photo is now your desktop picture") } else { tr("macOS didn't accept this photo as a desktop picture") });
            }
            (Act::OpenWith(app), _) => {
                let ok = std::process::Command::new("open").arg("-a").arg(app).arg(&item.path).spawn();
                if ok.is_err() {
                    self.say(tr("The application couldn't be opened"));
                }
            }
            (Act::Reveal, _) => {
                let _ = std::process::Command::new("open").arg("-R").arg(&item.path).spawn();
            }
            (Act::Edit(first), Some(v)) => v.start_edit(first),
            (act @ (Act::Open | Act::Edit(_)), None) => {
                if let Some(i) = self.view.iter().position(|x| x.id == item.id) {
                    self.open_photo(i);
                    if let (Act::Edit(first), Some(v)) = (act, &mut self.viewer) {
                        v.start_edit(first);
                    }
                }
            }
            (Act::Step(n), Some(v)) => v.step(n, self.view.len()),
            (Act::Slides, Some(v)) => v.toggle_slides(),
            (Act::Strip, Some(v)) => v.strip_pinned = !v.strip_pinned,
            (Act::Info, Some(v)) => v.info = !v.info,
            (Act::Mark(m), Some(v)) => v.mark = if v.mark == Some(m) { None } else { Some(m) },
            _ => {}
        }
    }

    /// Photos and the JPGs hidden behind them go to the Trash.
    fn discard(&mut self, ctx: &egui::Context, items: &[Arc<Item>]) {
        let files = self.files(items);
        files.iter().for_each(|i| self.saver.forget(i));
        let free = self.saver.free(files.iter().map(|i| i.path.clone()).collect());
        let sure = self.erase_freely;
        self.in_background(ctx, move || {
            free();
            Outcome::Trashed(discard(files, sure))
        });
    }

    fn rename_many(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.renaming.take() else { return };
        let (mut go, mut stop) = (false, false);
        let list: Vec<_> =
            r.files.iter().map(|i| (i.clone(), self.meta.get(&i.id).and_then(|m| m.taken.clone()))).collect();
        let modal = egui::Modal::new(egui::Id::unique("rename-many")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
            ui.set_width(420.0);
            let title = trf("Rename: {}", &[&lang::count(r.many.len(), "photo|photos")]);
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.add_space(6.0);
            let e = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(f32::INFINITY));
            if std::mem::take(&mut r.fresh) {
                e.request_focus();
            }
            go = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                for (mark, label) in [("{name}", tr("Old name")), ("{date}", tr("Date")), ("{time}", tr("Time")), ("{n}", tr("Number"))] {
                    if ui.small_button(label).on_hover_text(mark).clicked() {
                        r.text.push_str(mark);
                    }
                }
            });
            ui.add_space(4.0);
            let made = names_by(&r.text, &list);
            match &made {
                Ok(n) => {
                    for (old, new) in n.iter().take(3) {
                        ui.label(egui::RichText::new(format!("{}  →  {new}", old.name)).size(12.0).weak());
                    }
                }
                Err(t) => {
                    ui.label(egui::RichText::new(*t).size(12.0).color(kit::REJECTED));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                go |= ui.add_enabled(made.is_ok(), egui::Button::new(tr("Rename"))).clicked();
                stop = ui.button(tr("Cancel")).clicked();
            });
        });
        if go && let Ok(mut list) = names_by(&r.text, &list) {
            list.retain(|(i, name)| i.name != *name);
            if !list.is_empty() {
                self.in_background(ctx, move || match rename_set(&list) {
                    Ok(done) => Outcome::Renamed(done, true),
                    Err(t) => Outcome::Said(t),
                });
            }
        } else if !stop && !modal.should_close() {
            r.fresh |= go;
            self.renaming = Some(r);
        }
    }

    /// Rename window and the short message; drawn above everything else.
    pub fn overlays(&mut self, ctx: &egui::Context) {
        if self.renaming.as_ref().is_some_and(|r| !r.many.is_empty()) {
            self.rename_many(ctx);
        } else if let Some(mut r) = self.renaming.take() {
            let mut go = false;
            let mut stop = false;
            let modal = egui::Modal::new(egui::Id::unique("rename")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(egui::RichText::new(tr("Rename photo")).size(15.0).strong());
                ui.add_space(6.0);
                let e = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(f32::INFINITY));
                if std::mem::take(&mut r.fresh) {
                    e.request_focus();
                }
                go = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let ext = r.item.name.rsplit_once('.').map_or("", |x| x.1);
                ui.label(egui::RichText::new(trf("The .{} extension stays.", &[&ext])).size(12.0).weak());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    go |= ui.button(tr("Rename")).clicked();
                    stop = ui.button(tr("Cancel")).clicked();
                });
            });
            if go {
                match new_name(&r.item.name, &r.text) {
                    Ok(name) if name != r.item.name => {
                        // The extension is taken from each file, the checked text is the same for all.
                        let list: Vec<_> =
                            r.files.iter().filter_map(|i| Some((i.clone(), new_name(&i.name, &r.text).ok()?))).collect();
                        self.in_background(ctx, move || match rename_set(&list) {
                            Ok(done) => Outcome::Renamed(done, true),
                            Err(t) => Outcome::Said(t),
                        });
                    }
                    Ok(_) => {}
                    Err(t) => {
                        self.say(t);
                        r.fresh = true;
                        self.renaming = Some(r);
                    }
                }
            } else if !stop && !modal.should_close() {
                self.renaming = Some(r);
            }
        }
        self.help_window(ctx);
        self.import_windows(ctx);
        self.export_windows(ctx);
        self.words_window(ctx);
        if let Some(items) = self.clearing.take() {
            let (mut go, mut stop) = (false, false);
            let modal = egui::Modal::new(egui::Id::unique("clear")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(egui::RichText::new(tr("Clear away rejected photos?")).size(15.0).strong());
                ui.add_space(4.0);
                let files = self.files(&items).len();
                let photos = lang::count(items.len(), "photo|photos");
                ui.label(if files > items.len() {
                    trf("{} ({} with the JPGs from the camera)", &[&photos, &lang::count(files, "file|files")])
                } else {
                    photos
                });
                ui.label(egui::RichText::new(tr("They go to the Trash and ⌘Z returns them. A disk without Trash asks first.")).size(12.5).weak());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    go = ui.button(tr("Move to Trash")).clicked();
                    stop = ui.button(tr("Cancel")).clicked();
                });
                go |= ui.input(|i| i.key_pressed(Key::Enter));
            });
            if go {
                self.discard(ctx, &items);
            } else if !stop && !modal.should_close() {
                self.clearing = Some(items);
            }
        }
        if let Some((items, bin)) = self.doomed.take() {
            let (mut go, mut stop) = (false, false);
            let modal = egui::Modal::new(egui::Id::unique("erase")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(egui::RichText::new(tr("Delete the photo permanently?")).size(15.0).strong());
                ui.add_space(4.0);
                let more = if items.len() > 1 { format!("  ({})", lang::count(items.len(), "file|files")) } else { String::new() };
                ui.label(egui::RichText::new(format!("{}{more}", items[0].name)).strong());
                let text = if bin {
                    tr("This disk has no Trash like the one on your Mac. The network disk does keep deleted files in its own recycle bin (the #recycle folder), where you can get them back.")
                } else {
                    tr("This disk has no Trash, so the photo is deleted right away and can't be recovered.")
                };
                ui.label(egui::RichText::new(text).size(12.5).weak());
                ui.add_space(6.0);
                ui.checkbox(&mut self.erase_freely, tr("Don't ask again until I quit Blesk"));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let b = egui::Button::new(egui::RichText::new(tr("Delete")).color(Color32::WHITE)).fill(Color32::from_rgb(176, 50, 40));
                    go = ui.add(b).clicked();
                    stop = ui.button(tr("Cancel")).clicked();
                });
                go |= ui.input(|i| i.key_pressed(Key::Enter));
            });
            if go {
                let free = self.saver.free(items.iter().map(|i| i.path.clone()).collect());
                self.in_background(ctx, move || {
                    free();
                    let mut out = Cleared::default();
                    items.iter().for_each(|i| out.erase(i));
                    Outcome::Trashed(out)
                });
            } else if stop || modal.should_close() {
                self.erase_freely = false;
            } else {
                self.doomed = Some((items, bin));
            }
        }
        if let Some((text, at)) = &self.said {
            let left = 4.0 - at.elapsed().as_secs_f32();
            if left <= 0.0 {
                self.said = None;
                return;
            }
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("said")));
            let k = (left * 3.0).min(1.0);
            let screen = ctx.content_rect();
            let g = p.layout(text.clone(), kit::font(14.0), TEXT, screen.width() * 0.7);
            let at = screen.center_bottom() - vec2(0.0, 64.0);
            let r = Align2::CENTER_BOTTOM.anchor_size(at, g.size());
            p.rect_filled(r.expand2(vec2(16.0, 9.0)), 9.0, Color32::from_black_alpha((215.0 * k) as u8));
            p.galley_with_override_text_color(r.min, g, TEXT.gamma_multiply(k));
            ctx.request_repaint_after(Duration::from_millis(if left < 0.4 { 16 } else { 200 }));
        }
    }
}

const BROWSING: [(&str, &str); 10] = [
    ("⌘ + click, ⇧ + click", mark("Select more photos")),
    ("⌘A", mark("Select all")),
    ("⇧ + ← → ↑ ↓", mark("Extend the selection")),
    ("Enter", mark("Open")),
    ("⌘ + −", mark("Thumbnail size")),
    ("⌘F", mark("Search")),
    ("⌘↑", mark("Up one folder")),
    ("⌘I", mark("Import from a card")),
    ("Tab", mark("Between folders and photos")),
    ("Esc", mark("Cancel the selection")),
];
const BOTH: [(&str, &str); 13] = [
    ("0 – 5", mark("Rating")),
    ("6 – 9", mark("Color label")),
    ("P", mark("Keep")),
    ("X", mark("Reject")),
    ("U", mark("Clear the mark")),
    ("C", mark("Compare side by side")),
    ("⌘Z", mark("Undo")),
    ("⌘⌫", mark("Move to Trash")),
    ("E", mark("Edit")),
    ("W", mark("Keywords and description")),
    ("⇧⌘E", mark("Export")),
    ("⇧⌘C, ⇧⌘V", mark("Copy and paste edits")),
    ("⌘C", mark("Copy")),
];
const VIEWING: [(&str, &str); 10] = [
    ("← →", mark("Previous and next photo")),
    ("Z", mark("Actual size (100%)")),
    ("+ −", mark("Zoom in and out")),
    ("K", mark("Keep zoom between photos")),
    ("I", mark("Photo details")),
    ("F", mark("Mark sharp places and the focus point")),
    ("J", mark("Mark overexposure and black")),
    ("T", mark("Filmstrip")),
    ("S", mark("Slideshow")),
    ("Esc", mark("Back to the browser")),
];

impl App {
    fn help_window(&mut self, ctx: &egui::Context) {
        // The character decides, "?" is on a different key on every keyboard.
        let asked = ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(t) if t == "?")));
        let editing = self.viewer.as_ref().is_some_and(Viewer::editing);
        if asked && !ctx.text_edit_focused() && !editing && (self.help || !self.asking()) {
            self.help = !self.help;
        }
        if !self.help {
            return;
        }
        // In a small window the room between things gives way first.
        let size = ctx.content_rect().size();
        let room = ((size.x - 830.0) / 250.0).min((size.y - 420.0) / 270.0).clamp(0.2, 1.0);
        let modal = egui::Modal::new(egui::Id::unique("help")).frame(kit::dialog(ctx, 30.0 * room)).show(ctx, |ui| {
            ui.label(egui::RichText::new(tr("Keyboard shortcuts")).size(20.0).strong());
            ui.add_space(24.0 * room);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 44.0 * room;
                let parts: [(&str, &[(&str, &'static str)]); 3] =
                    [(tr("Browser"), &BROWSING), (tr("Everywhere"), &BOTH), (tr("Open photo"), &VIEWING)];
                for (n, (title, rows)) in parts.into_iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(title).size(14.0).color(kit::ACCENT));
                        ui.add_space(12.0 * room);
                        egui::Grid::new(("help", n)).num_columns(2).spacing([22.0 * room, 5.0 + 8.0 * room]).show(ui, |ui| {
                            for (key, what) in rows {
                                let key = key.replace("click", tr("click"));
                                ui.label(egui::RichText::new(key).strong());
                                ui.label(tr(what));
                                ui.end_row();
                            }
                        });
                    });
                }
            });
            ui.add_space(24.0 * room);
            ui.spacing_mut().button_padding = egui::vec2(20.0, 7.0);
            ui.button(tr("Close")).clicked()
        });
        if modal.inner || modal.should_close() {
            self.help = false;
        }
    }
}

fn flag_rows(ui: &mut egui::Ui, out: &mut Option<Act>) {
    row(ui, out, tr("Keep"), "P", Act::Flag(Flag::Kept));
    row(ui, out, tr("Reject"), "X", Act::Flag(Flag::Rejected));
    row(ui, out, tr("Clear the mark"), "U", Act::Flag(Flag::None));
}

fn row(ui: &mut egui::Ui, out: &mut Option<Act>, name: &str, key: &str, a: Act) {
    if ui.add(egui::Button::new(name).shortcut_text(key)).clicked() {
        *out = Some(a);
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_names_by_a_pattern() {
        let item = |n: &str| (Arc::new(scan::make_item(format!("/a/{n}").into(), 1, 1, 1, 1, false).unwrap()), Some("2024:05:01 12:33:10".to_owned()));
        let list = [item("x{n}.arw"), item("x{n}.jpg"), item("y.jpg")];
        let names = |p: &str| names_by(p, &list).map(|v| v.into_iter().map(|x| x.1).collect::<Vec<_>>());
        assert_eq!(names("{date} {n}").unwrap(), ["2024-05-01 001.arw", "2024-05-01 001.jpg", "2024-05-01 002.jpg"]);
        assert_eq!(names("{time}_{name}").unwrap(), ["123310_x{n}.arw", "123310_x{n}.jpg", "123310_y.jpg"]);
        assert!(names("same").is_err() && names("a/{n}").is_err() && names("").is_err());
    }

    #[test]
    fn renaming_is_careful() {
        assert_eq!(new_name("a.ARW", " Kjóto 1 ").unwrap(), "Kjóto 1.ARW");
        assert!(new_name("a.jpg", "  ").is_err() && new_name("a.jpg", "x/y").is_err());
        assert!(new_name("a.jpg", ".x").is_err());
        let dir = std::env::temp_dir().join(format!("blesk-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.jpg", "b.jpg"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let a = scan::make_item(dir.join("a.jpg"), 5, 1, 1, 1, false).unwrap();
        assert!(rename_file(&a, "b.jpg").is_err());
        assert_eq!(std::fs::read(dir.join("b.jpg")).unwrap(), b"b.jpg");
        let to = rename_file(&a, "A.jpg").unwrap().path;
        assert!(to.ends_with("A.jpg") && to.exists());
        // The settings are renamed together with the RAW.
        for n in ["r.arw", "r.xmp", "s.xmp"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let l = scan::list(&dir).unwrap();
        let r = l.items.iter().find(|i| i.name == "r.arw").unwrap();
        assert!(rename_file(r, "s.arw").is_err() && dir.join("r.arw").exists());
        let new = rename_file(r, "t.arw").unwrap();
        assert!(new.path.exists() && new.side.unwrap().path == dir.join("t.xmp"));
        assert_eq!(std::fs::read(dir.join("t.xmp")).unwrap(), b"r.xmp");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renaming_never_overwrites_a_similar_name() {
        let dir = std::env::temp_dir().join(format!("blesk-similar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["Západ.jpg", "Zapad.jpg", "Východ.arw", "Východ.xmp", "Vychod.xmp"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let l = scan::list(&dir).unwrap();
        let at = |n: &str| l.items.iter().find(|i| i.name == n).unwrap().clone();
        assert!(rename_file(&at("Západ.jpg"), "Zapad.jpg").is_err());
        assert!(rename_file(&at("Západ.jpg"), "ZAPAD.jpg").is_err());
        assert!(rename_file(&at("Východ.arw"), "Vychod.arw").is_err());
        for n in ["Západ.jpg", "Zapad.jpg", "Východ.arw", "Východ.xmp", "Vychod.xmp"] {
            assert_eq!(std::fs::read_to_string(dir.join(n)).unwrap(), n);
        }
        // Letter case alone and a free name without diacritics still work, together with the settings.
        assert!(rename_file(&at("Západ.jpg"), "západ.jpg").is_ok());
        std::fs::remove_file(dir.join("Vychod.xmp")).unwrap();
        let new = rename_file(&at("Východ.arw"), "Vychod.arw").unwrap();
        assert_eq!(std::fs::read_to_string(new.side.unwrap().path).unwrap(), "Východ.xmp");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn erasing_a_dng_keeps_the_settings_of_another_raw() {
        let dir = std::env::temp_dir().join(format!("blesk-dng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.arw", "a.dng", "a.xmp"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let l = scan::list(&dir).unwrap();
        let at = |n: &str| l.items.iter().find(|i| i.name == n).unwrap().clone();
        assert!(erase(&at("a.dng")).is_ok());
        assert!(!dir.join("a.dng").exists() && dir.join("a.arw").exists() && dir.join("a.xmp").exists());
        assert!(erase(&at("a.arw")).is_ok() && !dir.join("a.xmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn erasing_takes_the_settings_too() {
        let dir = std::env::temp_dir().join(format!("blesk-delete-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.arw", "a.xmp", "b.jpg", "b.xmp", "c.arw"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let l = scan::list(&dir).unwrap();
        let at = |n: &str| l.items.iter().find(|i| i.name == n).unwrap().clone();
        assert!(erase(&at("a.arw")).is_ok());
        assert!(!dir.join("a.arw").exists() && !dir.join("a.xmp").exists());
        // A foreign file next to an ordinary photo stays.
        assert!(erase(&at("b.jpg")).is_ok() && dir.join("b.xmp").exists());
        // Settings that appeared only after the list was read.
        std::fs::write(dir.join("c.xmp"), "c").unwrap();
        assert!(erase(&at("c.arw")).is_ok() && !dir.join("c.xmp").exists());
        assert!(erase(&at("c.arw")).is_err(), "there is nothing left to delete the second time");
        // When the photo cannot be deleted, its settings stay.
        std::fs::create_dir(dir.join("d.arw")).unwrap();
        std::fs::write(dir.join("d.xmp"), "d").unwrap();
        let d = scan::make_item(dir.join("d.arw"), 1, 1, 1, 1, true).unwrap();
        assert!(erase(&d).is_err() && dir.join("d.xmp").exists());
        assert!(!has_own_bin(&dir.join("b.jpg")));
        std::fs::create_dir(dir.join("#recycle")).unwrap();
        assert!(has_own_bin(&dir.join("x/b.jpg")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasted_edits_keep_own_crop() {
        let mut from = Look { exposure: 1.0, white: Some([5000.0, 3.0]), ..Look::default() };
        from.shape.angle = 4.0;
        let mut onto = Look { contrast: 0.5, ..Look::default() };
        onto.shape.orientation = 6;
        let l = pasted(&portable(&from), &onto, false);
        assert_eq!((l.exposure, l.contrast, l.white, l.shape), (1.0, 0.0, None, onto.shape));
        assert_eq!(pasted(&portable(&from), &onto, true).white, from.white);
    }
}
