//! Selecting several photos, RAW + JPG pairs, keeping and rejecting, and undo.

use crate::actions::{Outcome, rename_file};
use crate::app::{App, Filter};
use crate::decode::Kind;
use crate::lang::{self, tr, trf};
use crate::rating::{Flag, Mark};
use crate::scan::{Item, hash};
use crate::settings::Change;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a file was called and where it lies in the Trash, if the system said so.
pub type Gone = (PathBuf, Option<PathBuf>);

/// One step that can be taken back.
pub enum Step {
    /// Files moved to the Trash and the flags the photos had.
    Trash(Vec<Gone>, Vec<(PathBuf, Flag)>),
    /// The name before and the path now.
    Rename(Vec<(String, PathBuf)>),
    Marks(Mark, Vec<(PathBuf, u8)>),
    Flags(Vec<(PathBuf, Flag)>),
}

const STEPS: usize = 100;

/// The same shutter press: the folder and the name without the extension.
fn press_key(i: &Item) -> u64 {
    let stem = i.name.rsplit_once('.').map_or(i.name.as_str(), |x| x.0).to_lowercase();
    let dir = i.path.parent().map(|p| p.as_os_str().as_encoded_bytes()).unwrap_or_default();
    hash(&[dir, stem.as_bytes()])
}

/// Finds the JPG or HEIC that the camera saved together with a RAW; the key is the id of the RAW.
pub fn pairs(items: &[Arc<Item>]) -> HashMap<u64, Arc<Item>> {
    let mut raws: HashMap<u64, &Arc<Item>> = HashMap::new();
    for i in items.iter().filter(|i| i.kind == Kind::Raw) {
        let r = raws.entry(press_key(i)).or_insert(i);
        // A DNG is usually made later from the original RAW, the JPG belongs to the original.
        if r.ext == "dng" && i.ext != "dng" {
            *r = i;
        }
    }
    let mut out = HashMap::new();
    if raws.is_empty() {
        return out;
    }
    for i in items.iter().filter(|i| matches!(i.ext.as_str(), "jpg" | "jpeg" | "heic" | "heif" | "hif")) {
        if let Some(r) = raws.get(&press_key(i)) {
            out.entry(r.id).or_insert_with(|| i.clone());
        }
    }
    out
}

/// Puts files from the Trash back. Never overwrites anything; returns how many could not be returned.
fn restore(gone: &[Gone]) -> usize {
    let back = |(was, now): &Gone| {
        let Some(now) = now else { return false };
        was.symlink_metadata().is_err() && std::fs::rename(now, was).is_ok()
    };
    gone.iter().filter(|g| !back(g)).count()
}

/// Renames all the files or none of them.
pub fn rename_set(list: &[(Arc<Item>, String)]) -> Result<Vec<(Arc<Item>, Arc<Item>)>, String> {
    let mut done: Vec<(Arc<Item>, Arc<Item>)> = Vec::new();
    for (item, name) in list {
        match rename_file(item, name) {
            Ok(new) => done.push((item.clone(), Arc::new(new))),
            Err(t) => {
                for (old, new) in done.iter().rev() {
                    let _ = rename_file(new, &old.name);
                }
                return Err(t);
            }
        }
    }
    Ok(done)
}

impl App {
    // ------------------------------------------------------------ selection

    /// Photos an action on `item` applies to: the whole selection when the photo is part of it.
    pub fn targets(&self, item: &Arc<Item>) -> Vec<Arc<Item>> {
        if self.picked.contains(&item.id) {
            self.view.iter().filter(|i| self.picked.contains(&i.id)).cloned().collect()
        } else {
            vec![item.clone()]
        }
    }

    /// The photos together with the JPGs hidden behind them.
    pub fn files(&self, items: &[Arc<Item>]) -> Vec<Arc<Item>> {
        items.iter().flat_map(|i| [Some(i.clone()), self.pairs.get(&i.id).cloned()]).flatten().collect()
    }

    pub fn chosen(&self, index: usize) -> bool {
        !self.picked.is_empty() && self.photo(index).is_some_and(|i| self.picked.contains(&i.id))
    }

    /// Moves the selection like Finder does: ⌘ adds and takes away one photo, ⇧ takes a whole range.
    pub fn choose(&mut self, at: Option<usize>, add: bool, range: bool) {
        let was = self.selected;
        if range && let (Some(to), Some(from)) = (at, self.anchor.or(was)) {
            let (a, b) = (from.min(to), from.max(to));
            self.picked = (a..=b).filter_map(|i| self.photo(i)).map(|i| i.id).collect();
            self.anchor = Some(from);
        } else if add && let Some(to) = at {
            if self.picked.is_empty() {
                self.picked.extend(was.and_then(|s| self.photo(s)).map(|i| i.id));
            }
            if let Some(id) = self.photo(to).map(|i| i.id)
                && !self.picked.remove(&id)
            {
                self.picked.insert(id);
            }
            self.anchor = at;
        } else {
            self.picked.clear();
            self.anchor = at;
        }
        self.selected = at;
    }

    pub fn choose_all(&mut self) {
        self.picked = self.view.iter().map(|i| i.id).collect();
        if self.selected.and_then(|s| self.photo(s)).is_none() && !self.view.is_empty() {
            self.selected = Some(self.shown_folders.len());
        }
    }

    // ------------------------------------------------------------ stars and flags

    /// A pair counts as rated when either of its files is.
    pub fn stars_of(&self, item: &Item) -> u8 {
        self.mark_of(Mark::Stars, item)
    }

    pub fn label_of(&self, item: &Item) -> u8 {
        self.mark_of(Mark::Label, item)
    }

    fn mark_of(&self, m: Mark, item: &Item) -> u8 {
        match self.ratings.mark(m, item) {
            0 => self.pairs.get(&item.id).map_or(0, |j| self.ratings.mark(m, j)),
            n => n,
        }
    }

    pub fn rate(&mut self, items: &[Arc<Item>], stars: u8) {
        self.give(Mark::Stars, items, stars);
    }

    /// The label the photos already have is taken away, the same as in Lightroom.
    pub fn label(&mut self, items: &[Arc<Item>], label: u8) {
        let all = items.iter().all(|i| self.label_of(i) == label);
        self.give(Mark::Label, items, if all { 0 } else { label });
    }

    fn give(&mut self, m: Mark, items: &[Arc<Item>], value: u8) {
        let old: Vec<_> =
            items.iter().map(|i| (i.path.clone(), self.mark_of(m, i))).filter(|(_, s)| *s != value).collect();
        if !old.is_empty() {
            self.remember(Step::Marks(m, old));
        }
        self.put_marks(m, items.iter().map(|i| (i.clone(), value)).collect());
    }

    fn put_marks(&mut self, m: Mark, list: Vec<(Arc<Item>, u8)>) {
        let mut hidden = false;
        let mut lost = false;
        for (item, value) in list {
            hidden |= match (m, self.filter) {
                (Mark::Stars, _) => !self.stars.hit(value),
                (Mark::Label, Filter::Label(n)) => n != value,
                _ => false,
            };
            // Usually only the RAW is written, a JPG would have to be saved again whole.
            let other = self.pairs.get(&item.id).filter(|j| self.ratings.mark(m, j) != 0).cloned();
            for i in [Some(item), other].into_iter().flatten() {
                if self.ratings.mark(m, &i) != value && !self.keep_settings {
                    self.saver.send(&i, match m {
                        Mark::Stars => Change { stars: Some(value), ..Change::default() },
                        Mark::Label => Change { label: Some(value), ..Change::default() },
                    });
                }
                lost |= !self.ratings.set_mark(m, &i, value);
            }
        }
        self.unsaved = lost;
        if hidden {
            self.refilter();
        }
    }

    /// The list does not change while a photo is open; it is filtered again after closing.
    fn refilter(&mut self) {
        if self.viewer.is_none() {
            let at = self.selected;
            self.refresh();
            self.keep_near(at);
        }
    }

    pub fn flag(&mut self, items: &[Arc<Item>], flag: Flag) {
        let old: Vec<_> =
            items.iter().map(|i| (i.path.clone(), self.ratings.flag(&i.path))).filter(|(_, f)| *f != flag).collect();
        if !old.is_empty() {
            self.remember(Step::Flags(old));
        }
        self.put_flags(items.iter().map(|i| (i.path.clone(), flag)).collect());
    }

    fn put_flags(&mut self, list: Vec<(PathBuf, Flag)>) {
        self.unsaved = false;
        for (p, f) in &list {
            self.unsaved |= !self.ratings.set_flag(p, *f);
        }
        self.recount();
        if matches!(self.filter, Filter::Kept | Filter::Rejected | Filter::Undecided) {
            self.refilter();
        }
    }

    /// One is kept and the rest rejected; undo takes it back at once.
    pub fn decide(&mut self, keep: &Arc<Item>, rest: &[Arc<Item>]) {
        let new = [(keep, Flag::Kept)].into_iter().chain(rest.iter().map(|i| (i, Flag::Rejected)));
        let new: Vec<_> = new.map(|(i, f)| (i.path.clone(), f)).collect();
        self.remember(Step::Flags(new.iter().map(|(p, _)| (p.clone(), self.ratings.flag(p))).collect()));
        self.put_flags(new);
    }

    pub fn recount(&mut self) {
        self.rejected = self.items.iter().filter(|i| self.ratings.flag(&i.path) == Flag::Rejected).count();
    }

    /// Everything rejected in the open folder, whatever the filter shows.
    pub fn rejects(&self) -> Vec<Arc<Item>> {
        self.items.iter().filter(|i| self.ratings.flag(&i.path) == Flag::Rejected).cloned().collect()
    }

    // ------------------------------------------------------------ undo

    pub fn remember(&mut self, s: Step) {
        if self.steps.len() == STEPS {
            self.steps.remove(0);
        }
        self.steps.push(s);
    }

    pub fn undo(&mut self, ctx: &egui::Context) {
        let Some(step) = self.steps.pop() else {
            self.say(tr("There is nothing to undo"));
            return;
        };
        match step {
            Step::Marks(m, old) => {
                let first = old.first().map(|o| o.0.clone());
                let list = old.iter().filter_map(|(p, s)| Some((self.at_path(p)?, *s))).collect();
                self.put_marks(m, list);
                self.jump_to(first.as_deref());
                self.say(if m == Mark::Stars { tr("The rating is back") } else { tr("The label is back") });
            }
            Step::Flags(old) => {
                let first = old.first().map(|o| o.0.clone());
                self.put_flags(old);
                self.jump_to(first.as_deref());
                self.say(tr("The mark is back"));
            }
            Step::Rename(old) => {
                let list: Vec<_> = old.iter().filter_map(|(n, p)| Some((self.at_path(p)?, n.clone()))).collect();
                if list.len() != old.len() {
                    self.say(tr("The photo is no longer in its place."));
                    return;
                }
                self.in_background(ctx, move || match rename_set(&list) {
                    Ok(done) => Outcome::Renamed(done, false),
                    Err(t) => Outcome::Said(t),
                });
            }
            Step::Trash(gone, flags) => {
                self.in_background(ctx, move || {
                    let failed = restore(&gone);
                    Outcome::Restored(gone, flags, failed)
                });
            }
        }
    }

    pub fn restored(&mut self, gone: Vec<Gone>, flags: Vec<(PathBuf, Flag)>, failed: usize) {
        self.put_flags(flags);
        self.find = gone.first().map(|g| g.0.clone());
        self.rescan();
        self.say(if failed == 0 {
            tr("Returned from the Trash").to_owned()
        } else {
            trf("{} couldn't be returned, look in the Trash", &[&lang::count(failed, "file|files")])
        });
    }

    fn at_path(&self, p: &Path) -> Option<Arc<Item>> {
        self.items.iter().find(|i| i.path == p).cloned()
    }

    /// Shows the photo with the change. Returns false when it is not in the list.
    pub fn jump_to(&mut self, p: Option<&Path>) -> bool {
        let Some(p) = p else { return false };
        let here = |i: &Arc<Item>| i.path == p || self.pairs.get(&i.id).is_some_and(|j| j.path == p);
        let Some(at) = self.view.iter().position(here) else { return false };
        let total = self.view.len();
        match &mut self.viewer {
            Some(v) => v.go(at, total),
            None => {
                self.choose(Some(at + self.shown_folders.len()), false, false);
                self.reveal = true;
            }
        }
        true
    }

    /// The selection keeps only what is on screen: nothing hidden may be deleted along with it.
    pub fn trim_picked(&mut self) {
        if !self.picked.is_empty() {
            let shown: HashSet<u64> = self.view.iter().map(|i| i.id).collect();
            self.picked.retain(|id| shown.contains(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Settings;
    use crate::rating::Ratings;
    use crate::scan::make_item;

    fn item(p: &str) -> Arc<Item> {
        Arc::new(make_item(p.into(), 1, 1, 1, 1, false).unwrap())
    }

    #[test]
    fn raw_and_jpg_are_one_photo() {
        let all: Vec<_> =
            ["/a/1.dng", "/a/1.ARW", "/a/1.JPG", "/b/1.jpg", "/a/Á.arw", "/a/A.jpg", "/a/2.png", "/a/2.arw"]
                .map(item)
                .into();
        let p = pairs(&all);
        assert_eq!(p.len(), 1, "another folder, diacritics or a PNG do not make a pair");
        assert_eq!(p[&all[1].id].name, "1.JPG");
    }

    fn app(name: &str, files: &[&str]) -> (App, egui::Context, PathBuf) {
        let dir = std::env::temp_dir().join(format!("blesk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in files {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), dir.clone(), None);
        app.keep_settings = true;
        app.ratings = Ratings::load(false);
        wait(&mut app, &ctx, &|a| !a.scanning);
        (app, ctx, dir)
    }

    fn wait(app: &mut App, ctx: &egui::Context, done: &dyn Fn(&App) -> bool) {
        for _ in 0..500 {
            app.poll(ctx);
            app.poll_actions();
            if done(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("waited too long");
    }

    fn names(items: &[Arc<Item>]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn selection_like_in_finder() {
        let (mut a, _, dir) = app("select", &["1.arw", "1.jpg", "2.jpg", "3.jpg", "4.jpg", "5.jpg"]);
        assert_eq!(names(&a.view), ["1.arw", "2.jpg", "3.jpg", "4.jpg", "5.jpg"]);
        a.choose(Some(1), false, false);
        a.choose(Some(3), false, true);
        assert_eq!(names(&a.targets(&a.view[1].clone())), ["2.jpg", "3.jpg", "4.jpg"]);
        a.choose(Some(2), false, true);
        assert_eq!(a.picked.len(), 2, "the range starts where it began");
        a.choose(Some(0), true, false);
        a.choose(Some(1), true, false);
        assert_eq!(names(&a.targets(&a.view[0].clone())), ["1.arw", "3.jpg"]);
        assert_eq!(names(&a.files(&a.targets(&a.view[0].clone()))), ["1.arw", "1.jpg", "3.jpg"]);
        // A photo outside the selection is handled alone, and hidden photos leave the selection.
        assert_eq!(names(&a.targets(&a.view[4].clone())), ["5.jpg"]);
        a.choose_all();
        a.search = "3".into();
        a.refresh();
        assert_eq!(a.picked.len(), 1);
        a.choose(Some(0), false, false);
        assert!(a.picked.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stars_flags_and_undo() {
        let (mut a, ctx, dir) = app("flags", &["1.arw", "1.jpg", "2.jpg", "3.jpg"]);
        let jpg = a.pairs[&a.view[0].id].clone();
        a.ratings.set(&jpg, 2);
        assert_eq!(a.stars_of(&a.view[0]), 2);
        let two = a.view[..2].to_vec();
        a.rate(&two, 4);
        assert_eq!([&two[0], &jpg, &two[1]].map(|i| a.ratings.get(i)), [4, 4, 4]);
        a.flag(&two, Flag::Rejected);
        assert_eq!(a.rejected, 2);
        a.filter = Filter::Rejected;
        a.refresh();
        assert_eq!(names(&a.view), ["1.arw", "2.jpg"]);
        assert_eq!(names(&a.files(&a.rejects())), ["1.arw", "1.jpg", "2.jpg"]);
        a.filter = Filter::Undecided;
        a.refresh();
        assert_eq!(names(&a.view), ["3.jpg"]);
        a.filter = Filter::All;
        a.refresh();
        a.undo(&ctx);
        assert_eq!((a.rejected, a.ratings.get(&two[1])), (0, 4));
        a.undo(&ctx);
        assert_eq!((a.stars_of(&two[0]), a.stars_of(&two[1])), (2, 0));
        a.undo(&ctx);
        assert!(a.said.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pair_is_renamed_whole_or_not_at_all() {
        let (mut a, ctx, dir) = app("pair", &["1.arw", "1.jpg", "1.xmp", "2.jpg"]);
        let both = a.files(&a.view[..1].to_vec());
        let to = |stem: &str| -> Vec<_> { both.iter().map(|i| (i.clone(), format!("{stem}.{}", i.ext))).collect() };
        assert!(rename_set(&to("2")).is_err(), "2.jpg is another photo");
        for n in ["1.arw", "1.jpg", "1.xmp", "2.jpg"] {
            assert_eq!(std::fs::read_to_string(dir.join(n)).unwrap(), n);
        }
        a.ratings.set_flag(&both[0].path, Flag::Kept);
        let done = rename_set(&to("9")).unwrap();
        a.outcomes.0.send(Outcome::Renamed(done, true)).unwrap();
        a.poll_actions();
        assert_eq!(names(&a.files(&a.view)), ["2.jpg", "9.arw", "9.jpg"]);
        assert!(dir.join("9.xmp").exists());
        assert_eq!(a.ratings.flag(&dir.join("9.arw")), Flag::Kept);
        a.undo(&ctx);
        wait(&mut a, &ctx, &|a| a.view[0].name == "1.arw");
        assert!(dir.join("1.xmp").exists() && dir.join("1.jpg").exists() && !dir.join("9.jpg").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn returning_from_the_trash_overwrites_nothing() {
        let (mut a, ctx, dir) = app("return", &["1.jpg", "2.jpg"]);
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        for n in ["1.jpg", "2.jpg"] {
            std::fs::rename(dir.join(n), bin.join(n)).unwrap();
        }
        std::fs::write(dir.join("2.jpg"), "new").unwrap();
        let gone = ["1.jpg", "2.jpg"].map(|n| (dir.join(n), Some(bin.join(n)))).to_vec();
        a.remember(Step::Trash(gone, vec![(dir.join("1.jpg"), Flag::Rejected)]));
        a.undo(&ctx);
        wait(&mut a, &ctx, &|a| a.said.is_some() && !a.scanning && a.find.is_none());
        assert_eq!(std::fs::read_to_string(dir.join("1.jpg")).unwrap(), "1.jpg");
        assert_eq!(std::fs::read_to_string(dir.join("2.jpg")).unwrap(), "new");
        assert!(bin.join("2.jpg").exists());
        assert_eq!((a.rejected, a.selected), (1, Some(1)), "the folder comes first");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comparing_by_hand() {
        use egui::{Event, Key, Modifiers, Pos2};
        let (mut a, _, dir) = app("compare", &["1.jpg", "2.jpg", "3.jpg", "4.jpg", "5.jpg", "6.jpg"]);
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut press = |a: &mut App, key: Key, modifiers: Modifiers| {
            for events in [vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }], vec![]] {
                time += 0.4;
                let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1360.0, 860.0));
                let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), max_texture_side: Some(8192), events, ..Default::default() };
                let _ = ctx.run_ui(raw, |ui| {
                    a.poll(&ctx);
                    a.poll_actions();
                    if a.compare.is_some() {
                        a.show_compare(ui, 1200)
                    } else if a.viewer.is_some() {
                        a.show_viewer(ui, 1200)
                    } else {
                        a.show_browser(ui)
                    }
                    a.overlays(&ctx);
                });
            }
        };
        let left = |a: &App| a.compare.as_ref().unwrap().left().iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        // Without a selection: this photo and the next one.
        a.choose(Some(5), false, false);
        press(&mut a, Key::C, Modifiers::NONE);
        assert_eq!(left(&a), ["5.jpg", "6.jpg"]);
        press(&mut a, Key::Escape, Modifiers::NONE);
        assert!(a.compare.is_none());
        // Five chosen photos; the rejected one leaves and undo returns it.
        a.choose(Some(0), false, false);
        a.choose(Some(4), false, true);
        press(&mut a, Key::C, Modifiers::NONE);
        assert_eq!(left(&a).len(), 5);
        a.compare.as_mut().unwrap().focus = 1;
        press(&mut a, Key::X, Modifiers::NONE);
        assert_eq!(left(&a), ["1.jpg", "3.jpg", "4.jpg", "5.jpg"]);
        assert_eq!(a.ratings.flag(&dir.join("2.jpg")), Flag::Rejected);
        press(&mut a, Key::Z, Modifiers::COMMAND);
        assert_eq!(left(&a).len(), 5);
        assert_eq!(a.ratings.flag(&dir.join("2.jpg")), Flag::None);
        press(&mut a, Key::Z, Modifiers::NONE);
        assert_eq!(a.compare.as_ref().unwrap().zoom, Some(1.0));
        // Until nothing is left.
        for _ in 0..5 {
            press(&mut a, Key::X, Modifiers::NONE);
        }
        press(&mut a, Key::Escape, Modifiers::NONE);
        assert!(a.compare.is_none() && a.rejected == 5);
        // From an open photo and back to it.
        a.open_photo(5);
        press(&mut a, Key::C, Modifiers::NONE);
        assert!(a.compare.is_some() && a.viewer.is_some());
        press(&mut a, Key::Escape, Modifiers::NONE);
        assert!(a.compare.is_none() && a.viewer.is_some());
        press(&mut a, Key::F, Modifiers::NONE);
        assert_eq!(a.viewer.as_ref().unwrap().mark, Some(crate::compare::Marked::Focus));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Mouse and keys the way a person uses them, in the browser and in full screen.
    #[test]
    fn choosing_by_hand() {
        use egui::{Event, Key, Modifiers, PointerButton, Pos2};
        let (mut a, _, dir) = app("hand", &["1.arw", "1.jpg", "2.jpg", "3.jpg", "4.jpg"]);
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |a: &mut App, mut events: Vec<Event>, modifiers: Modifiers| {
            time += 0.4;
            events.insert(0, Event::ModifiersChanged(modifiers));
            let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1360.0, 860.0));
            let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), max_texture_side: Some(8192), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                a.poll(&ctx);
                a.poll_actions();
                if a.viewer.is_some() { a.show_viewer(ui, 1200) } else { a.show_browser(ui) }
                a.overlays(&ctx);
            });
            out.textures_delta.clear();
            let texts = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect().center())),
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        frame(&mut a, vec![], Modifiers::NONE);
        let texts = frame(&mut a, vec![], Modifiers::NONE);
        let place = |n: &str| texts.iter().find(|t| t.0 == n).unwrap().1 - egui::vec2(0.0, 60.0);
        assert!(texts.iter().any(|t| t.0 == "RAW + JPG") && !texts.iter().any(|t| t.0 == "1.jpg"));
        let spots = ["1.arw", "2.jpg", "3.jpg", "4.jpg"].map(place);
        let mut click = |a: &mut App, at: Pos2, modifiers: Modifiers| {
            frame(a, vec![Event::PointerMoved(at)], modifiers);
            for pressed in [true, false] {
                frame(a, vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers }], modifiers);
            }
        };
        click(&mut a, spots[1], Modifiers::NONE);
        assert_eq!((a.selected, a.picked.len()), (Some(1), 0));
        click(&mut a, spots[3], Modifiers::COMMAND);
        assert_eq!(names(&a.targets(&a.view[1].clone())), ["2.jpg", "4.jpg"]);
        click(&mut a, spots[3], Modifiers::COMMAND);
        assert_eq!(a.picked.len(), 1);
        click(&mut a, spots[0], Modifiers::NONE);
        click(&mut a, spots[2], Modifiers::SHIFT);
        assert_eq!(a.picked.len(), 3);
        let mut key = |a: &mut App, key: Key, modifiers: Modifiers| {
            for pressed in [true, false] {
                frame(a, vec![Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }], modifiers);
            }
        };
        key(&mut a, Key::X, Modifiers::NONE);
        assert_eq!((a.rejected, a.picked.len()), (3, 3));
        key(&mut a, Key::Z, Modifiers::COMMAND);
        assert_eq!(a.rejected, 0);
        key(&mut a, Key::Home, Modifiers::NONE);
        assert_eq!((a.selected, a.picked.len()), (Some(0), 0));
        key(&mut a, Key::ArrowRight, Modifiers::SHIFT);
        assert_eq!(a.picked.len(), 2);
        key(&mut a, Key::Escape, Modifiers::NONE);
        assert!(a.picked.is_empty());
        // One decision after another, in the browser and in full screen.
        key(&mut a, Key::Home, Modifiers::NONE);
        key(&mut a, Key::P, Modifiers::NONE);
        key(&mut a, Key::X, Modifiers::NONE);
        assert_eq!(a.selected, Some(2));
        a.open_photo(2);
        key(&mut a, Key::X, Modifiers::NONE);
        assert_eq!(a.viewer.as_ref().map(|v| v.index), Some(3));
        let flags = |a: &App| a.view.iter().map(|i| a.ratings.flag(&i.path)).collect::<Vec<_>>();
        assert_eq!(flags(&a), [Flag::Kept, Flag::Rejected, Flag::Rejected, Flag::None]);
        key(&mut a, Key::Z, Modifiers::COMMAND);
        assert_eq!((flags(&a)[2], a.viewer.as_ref().map(|v| v.index)), (Flag::None, Some(2)), "undo goes back to the photo");
        // A label is given with a digit and the same digit takes it away.
        key(&mut a, Key::Num7, Modifiers::NONE);
        assert_eq!((a.label_of(&a.view[2]), a.stars_of(&a.view[2])), (2, 0));
        key(&mut a, Key::Num7, Modifiers::NONE);
        assert_eq!(a.label_of(&a.view[2]), 0);
        key(&mut a, Key::Z, Modifiers::COMMAND);
        assert_eq!(a.label_of(&a.view[2]), 2, "undo returns the label");
        // Zoom is kept only when it was asked for.
        for (hold, kept) in [(true, true), (false, false)] {
            key(&mut a, Key::K, Modifiers::NONE);
            assert_eq!(a.set.hold, hold);
            a.viewer.as_mut().unwrap().zoom = Some(1.0);
            key(&mut a, if hold { Key::ArrowRight } else { Key::ArrowLeft }, Modifiers::NONE);
            assert_eq!(a.viewer.as_ref().unwrap().zoom.is_some(), kept);
        }
        frame(&mut a, vec![Event::Text("?".into())], Modifiers::NONE);
        assert!(a.help && a.asking());
        for pressed in [true, false] {
            let e = Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            frame(&mut a, vec![e], Modifiers::NONE);
        }
        assert!(!a.help && a.viewer.is_some(), "Esc closes only the window with shortcuts");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Uses the real Trash: `cargo test trash_and_back -- --ignored`. Everything is returned from it.
    #[test]
    #[ignore]
    fn trash_and_back() {
        let (mut a, ctx, dir) = app("trash", &["1.arw", "1.jpg", "1.xmp", "2.jpg", "3.jpg"]);
        let two = a.view[..2].to_vec();
        a.flag(&two, Flag::Rejected);
        a.choose(Some(0), false, false);
        a.choose(Some(1), false, true);
        a.perform(&ctx, &two[0], crate::actions::Act::Trash, None);
        wait(&mut a, &ctx, &|a| a.view.len() == 1);
        assert_eq!((std::fs::read_dir(&dir).unwrap().count(), a.rejected), (1, 0));
        a.undo(&ctx);
        wait(&mut a, &ctx, &|a| a.view.len() == 3 && !a.scanning);
        for n in ["1.arw", "1.jpg", "1.xmp", "2.jpg", "3.jpg"] {
            assert_eq!(std::fs::read_to_string(dir.join(n)).unwrap(), n);
        }
        assert_eq!(a.rejected, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
