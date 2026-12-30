//! Folder tree in the left panel. Subfolders are read only after unfolding.

use crate::lang::{mark, tr};
use crate::app::App;
use crate::browser::scroll_target;
use crate::kit::{self, ACCENT, FOLDER, HOVER, RAISED, TEXT, WEAK};
use crate::scan::{Folder, Scanner};
use eframe::egui::{self, Align2, Key, Rect, ScrollArea, Sense, Shape, Stroke, StrokeKind, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Row height.
const ROW: f32 = 24.0;
const INDENT: f32 = 14.0;
/// While an arrow is held, the folder opens only when the selection stops; meanwhile
/// every folder passed would be read needlessly (noticeable on a NAS).
const SETTLE: Duration = Duration::from_millis(180);

enum Row {
    Title(&'static str),
    Node { place: Place, name: String, depth: usize, open: bool, leaf: bool },
}

/// Place in the tree. The same folder can be in the tree several times (Pictures are also in
/// the home folder), so the root it is under belongs to the path.
#[derive(Clone, PartialEq, Debug)]
struct Place {
    root: PathBuf,
    path: PathBuf,
}

pub struct Tree {
    places: Vec<(&'static str, PathBuf)>,
    volumes: Vec<Folder>,
    /// Folders a person added to Favorites.
    pins: Vec<PathBuf>,
    /// The folder the menu was opened on.
    menu: Option<PathBuf>,
    open: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<Folder>>,
    rows: Vec<Row>,
    dirty: bool,
    /// The selected row.
    cursor: Option<Place>,
    /// Scroll the tree so that the selected row is visible.
    show: bool,
    center: bool,
    /// The arrows belong to the tree, not to the photos.
    pub focused: bool,
    moved: Option<Instant>,
    /// The selected folder still has to be opened.
    pending: bool,
    page: usize,
    /// Where on screen the tree starts (for the click test).
    #[cfg(test)]
    top: f32,
}

impl Tree {
    pub fn new() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
        let mut places: Vec<(&'static str, PathBuf)> = [
            (mark("Pictures"), "Pictures"),
            (mark("Desktop"), "Desktop"),
            (mark("Documents"), "Documents"),
            (mark("Downloads"), "Downloads"),
        ]
        .into_iter()
        .map(|(n, d)| (n, home.join(d)))
        .collect();
        places.push((mark("Home folder"), home));
        Self {
            places,
            volumes: Vec::new(),
            pins: Vec::new(),
            menu: None,
            open: HashSet::new(),
            children: HashMap::new(),
            rows: Vec::new(),
            dirty: true,
            cursor: None,
            show: false,
            center: false,
            focused: false,
            moved: None,
            pending: false,
            page: 1,
            #[cfg(test)]
            top: 0.0,
        }
    }

    /// The language has changed.
    pub fn retitle(&mut self) {
        self.dirty = true;
    }

    pub fn set_volumes(&mut self, v: Vec<Folder>) {
        self.volumes = v;
        self.dirty = true;
    }

    pub fn set_pins(&mut self, pins: Vec<PathBuf>) {
        self.pins = pins;
        self.dirty = true;
    }

    pub fn set_children(&mut self, path: PathBuf, folders: Vec<Folder>) {
        self.children.insert(path, folders);
        self.dirty = true;
    }

    fn expand(&mut self, path: &Path, scanner: &Scanner) {
        if self.open.insert(path.to_owned()) {
            scanner.children(path);
        }
        self.dirty = true;
    }

    /// Unfolds the path to a folder and shows it.
    pub fn reveal(&mut self, path: &Path, scanner: &Scanner) {
        self.pending = false;
        self.show = true;
        // Selected directly in the tree: the row is already visible and the selection must not jump elsewhere.
        if self.cursor.as_ref().is_some_and(|c| c.path == path) && self.exact().is_some() {
            return;
        }
        let root = self
            .places
            .iter()
            .map(|p| &p.1)
            .chain(&self.pins)
            .chain(self.volumes.iter().map(|v| &v.path))
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.components().count())
            .cloned();
        if let Some(root) = &root {
            let mut up: Vec<&Path> = path
                .ancestors()
                .skip(1)
                .take_while(|a| a.starts_with(root))
                .collect();
            up.reverse();
            for a in up {
                self.expand(a, scanner);
            }
        }
        self.center = true;
        self.cursor = Some(Place { root: root.unwrap_or_default(), path: path.to_owned() });
    }

    fn rebuild(&mut self) {
        let mut rows = vec![Row::Title(tr("Favorites"))];
        for (name, path) in &self.places {
            self.push(&mut rows, path, path, tr(name), 0);
        }
        for path in &self.pins {
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            self.push(&mut rows, path, path, &name, 0);
        }
        if !self.volumes.is_empty() {
            rows.push(Row::Title(tr("Disks")));
            for v in &self.volumes {
                self.push(&mut rows, &v.path, &v.path, &v.name, 0);
            }
        }
        self.rows = rows;
        self.dirty = false;
    }

    fn push(&self, rows: &mut Vec<Row>, root: &Path, path: &Path, name: &str, depth: usize) {
        let kids = self.children.get(path);
        let open = self.open.contains(path);
        rows.push(Row::Node {
            place: Place { root: root.to_owned(), path: path.to_owned() },
            name: name.to_owned(),
            depth,
            open,
            leaf: kids.is_some_and(Vec::is_empty),
        });
        if open && depth < 40 {
            for k in kids.into_iter().flatten() {
                self.push(rows, root, &k.path, &k.name, depth + 1);
            }
        }
    }

    fn place(&self, row: usize) -> Option<&Place> {
        match self.rows.get(row)? {
            Row::Node { place, .. } => Some(place),
            Row::Title(_) => None,
        }
    }

    fn exact(&self) -> Option<usize> {
        let c = self.cursor.as_ref()?;
        (0..self.rows.len()).find(|i| self.place(*i) == Some(c))
    }

    /// Row of the selection; when hidden in a folded folder, the nearest visible one above it.
    fn at(&self) -> Option<usize> {
        self.exact().or_else(|| {
            let c = self.cursor.as_ref()?;
            (0..self.rows.len())
                .filter_map(|i| Some((i, self.place(i)?)))
                .filter(|(_, p)| c.path.starts_with(&p.path))
                .max_by_key(|(_, p)| (p.root == c.root, p.path.components().count()))
                .map(|(i, _)| i)
        })
    }

    fn select(&mut self, row: usize) {
        if let Some(p) = self.place(row).cloned()
            && self.cursor.as_ref() != Some(&p)
        {
            self.cursor = Some(p);
            self.pending = true;
        }
        self.show = true;
    }

    /// Moves the selection by `step` folders; titles are skipped.
    fn walk(&mut self, step: isize) {
        let nodes: Vec<usize> = (0..self.rows.len()).filter(|i| self.place(*i).is_some()).collect();
        let now = self.at().and_then(|r| nodes.iter().position(|n| *n == r));
        let to = match now {
            Some(n) => n.saturating_add_signed(step).min(nodes.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(r) = nodes.get(to) {
            self.select(*r);
        }
    }

    /// Left: folds the folder; a folded one goes to its parent.
    fn fold(&mut self) {
        let Some(r) = self.at() else { return };
        let Row::Node { place, depth, open, leaf, .. } = &self.rows[r] else { return };
        if *open && !leaf {
            self.open.remove(&place.path);
            self.dirty = true;
            self.select(r);
        } else if let Some(up) = (0..r)
            .rev()
            .find(|i| matches!(&self.rows[*i], Row::Node { depth: d, .. } if d < depth))
        {
            self.select(up);
        }
    }

    /// Right: unfolds the folder; an unfolded one goes to its first subfolder.
    fn unfold(&mut self, scanner: &Scanner) {
        let Some(r) = self.at() else { return };
        let Row::Node { place, depth, open, leaf, .. } = &self.rows[r] else { return };
        if !open {
            let path = place.path.clone();
            self.expand(&path, scanner);
            self.select(r);
        } else if !leaf
            && matches!(self.rows.get(r + 1), Some(Row::Node { depth: d, .. }) if d > depth)
        {
            self.select(r + 1);
        }
    }
}

impl App {
    /// Keys in the folder tree.
    pub fn tree_keys(&mut self, ctx: &egui::Context) {
        if self.tree.dirty {
            self.tree.rebuild();
        }
        let before = self.tree.cursor.clone();
        let page = self.tree.page as isize;
        let (step, home, end, left, right, enter) = ctx.input(|i| {
            let n = |k| i.num_presses(k) as isize;
            let step = n(Key::ArrowDown) - n(Key::ArrowUp)
                + (n(Key::PageDown) - n(Key::PageUp)) * page;
            let k = |k| i.key_pressed(k);
            (step, k(Key::Home), k(Key::End), k(Key::ArrowLeft), k(Key::ArrowRight), k(Key::Enter))
        });
        if home || end {
            let all = self.tree.rows.len() as isize;
            self.tree.walk(if home { -all } else { all });
        } else if step != 0 {
            self.tree.walk(step);
        } else if left {
            self.tree.fold();
        } else if right {
            self.tree.unfold(&self.scanner);
        }
        if self.tree.cursor != before {
            // A single press opens at once, a fast series only after stopping.
            let quick = self.tree.moved.is_some_and(|t| t.elapsed() < SETTLE);
            self.tree.moved = Some(Instant::now());
            if !quick {
                self.open_chosen();
            }
        }
        if enter {
            self.open_chosen();
            self.focus_photos();
        }
    }

    /// What can be done with a folder besides opening it.
    pub fn folder_menu(&mut self, ui: &mut egui::Ui, path: &Path) {
        let pinned = self.set.pins.iter().any(|p| p == path);
        let own = self.tree.places.iter().any(|p| p.1 == path);
        if !own && ui.button(if pinned { tr("Remove from Favorites") } else { tr("Add to Favorites") }).clicked() {
            self.pin(path, !pinned);
            ui.close();
        }
        if ui.button(tr("Show in Finder")).clicked() {
            let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
            ui.close();
        }
    }

    fn pin(&mut self, path: &Path, on: bool) {
        self.set.pins.retain(|p| p != path);
        if on {
            self.set.pins.push(path.to_owned());
        }
        self.tree.set_pins(self.set.pins.clone());
    }

    fn open_chosen(&mut self) {
        if std::mem::take(&mut self.tree.pending)
            && let Some(c) = &self.tree.cursor
            && c.path != self.folder
        {
            self.open_folder(c.path.clone());
        }
    }

    pub fn show_tree(&mut self, ui: &mut egui::Ui) {
        if self.tree.pending {
            let left = self.tree.moved.map_or(Duration::ZERO, |t| SETTLE.saturating_sub(t.elapsed()));
            if left.is_zero() {
                self.open_chosen();
            } else {
                ui.ctx().request_repaint_after(left);
            }
        }
        if self.tree.dirty {
            self.tree.rebuild();
        }
        let mut area = ScrollArea::vertical().id_salt("tree").auto_shrink([false, false]);
        // Subfolders are read in the background, so we wait for the row.
        if self.tree.show
            && let Some(i) = self.tree.exact()
        {
            let id = ui.make_persistent_id("tree-view");
            let top = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
            let content = self.tree.rows.len() as f32 * ROW + 8.0;
            let row = (i as f32 * ROW, ROW);
            let center = std::mem::take(&mut self.tree.center);
            if let Some(to) = scroll_target(top, ui.available_height(), content, row, center) {
                // Same reason as with photos: the bounds of the last frame would undo the scroll.
                ui.spacing_mut().scroll.kinetic.rubber_band = false;
                area = area.vertical_scroll_offset(to);
            }
            self.tree.show = false;
        }

        let mut go = None;
        let mut pressed = false;
        let mut toggle = None;
        let out = area.show_viewport(ui, |ui, view| {
            let total = self.tree.rows.len() as f32 * ROW + 8.0;
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::click());
            #[cfg(test)]
            {
                self.tree.top = rect.top();
            }
            pressed = resp.is_pointer_button_down_on() || resp.clicked();
            let p = ui.painter();
            let hover = resp.hover_pos().map(|q| ((q.y - rect.top()) / ROW) as usize);
            if resp.secondary_clicked() {
                self.tree.menu = hover.and_then(|i| self.tree.place(i)).map(|p| p.path.clone());
            }
            let from = (view.top() / ROW).max(0.0) as usize;
            let to = ((view.bottom() / ROW) as usize + 1).min(self.tree.rows.len());
            for i in from..to {
                let r = Rect::from_min_size(
                    pos2(rect.left(), rect.top() + i as f32 * ROW),
                    vec2(rect.width(), ROW),
                );
                match &self.tree.rows[i] {
                    Row::Title(t) => {
                        let r = r.shrink2(vec2(12.0, 0.0)).translate(vec2(0.0, 2.0));
                        kit::text_in(p, r, Align2::LEFT_CENTER, t, 11.0, WEAK);
                    }
                    Row::Node { place, name, depth, open, leaf } => {
                        let here = self.tree.cursor.as_ref() == Some(place);
                        let fill = match (here, hover == Some(i)) {
                            (true, _) => Some(RAISED),
                            (_, true) => Some(HOVER),
                            _ => None,
                        };
                        if let Some(c) = fill {
                            p.rect_filled(r.shrink2(vec2(5.0, 0.5)), 4.0, c);
                        }
                        if here && self.tree.focused {
                            let line = Stroke::new(1.5, ACCENT);
                            p.rect_stroke(r.shrink2(vec2(5.0, 0.5)), 4.0, line, StrokeKind::Inside);
                        }
                        let x = r.left() + 10.0 + *depth as f32 * INDENT;
                        let c = pos2(x + 6.0, r.center().y);
                        if !leaf {
                            let pts = if *open {
                                vec![c + vec2(-3.5, -2.0), c + vec2(0.0, 2.0), c + vec2(3.5, -2.0)]
                            } else {
                                vec![c + vec2(-1.8, -3.5), c + vec2(2.0, 0.0), c + vec2(-1.8, 3.5)]
                            };
                            p.add(Shape::line(pts, Stroke::new(1.4, WEAK)));
                        }
                        let icon = Rect::from_center_size(pos2(x + 23.0, c.y), vec2(16.0, 14.0));
                        kit::paint_folder(p, icon, FOLDER);
                        let text = Rect::from_min_max(
                            pos2(x + 36.0, r.top()),
                            pos2(r.right() - 10.0, r.bottom()),
                        );
                        kit::text_in(p, text, Align2::LEFT_CENTER, name, 13.0, TEXT);
                        if resp.clicked() && hover == Some(i) {
                            let on_arrow = resp
                                .interact_pointer_pos()
                                .is_some_and(|q| q.x < x + 14.0 && !leaf);
                            if on_arrow {
                                toggle = Some(place.path.clone());
                            } else {
                                go = Some(place.clone());
                            }
                        } else if resp.double_clicked() && hover == Some(i) {
                            toggle = Some(place.path.clone());
                        }
                    }
                }
            }
            resp
        });
        if let Some(path) = self.tree.menu.clone() {
            out.inner.context_menu(|ui| self.folder_menu(ui, &path));
        }
        let id = ui.make_persistent_id("tree-view");
        ui.data_mut(|d| d.insert_temp(id, out.state.clamped_offset().y));
        self.tree.page = ((out.inner_rect.height() / ROW) as usize).saturating_sub(1).max(1);
        if pressed && !self.tree.focused {
            self.tree.focused = true;
            ui.ctx().request_repaint();
        }

        if let Some(p) = toggle {
            if self.tree.open.remove(&p) {
                self.tree.dirty = true;
            } else {
                self.tree.expand(&p, &self.scanner);
            }
            ui.ctx().request_repaint();
        }
        if let Some(p) = go {
            self.tree.expand(&p.path, &self.scanner);
            self.tree.cursor = Some(p.clone());
            self.tree.pending = false;
            if p.path != self.folder {
                self.open_folder(p.path);
            }
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Settings;
    use eframe::egui::{Event, Modifiers, RawInput};

    /// Presses a key in the real browser (without a window) and lets the reading of folders finish.
    fn press(app: &mut App, ctx: &egui::Context, key: Option<Key>) {
        for n in 0..12 {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
                ..Default::default()
            };
            if n == 0 && let Some(key) = key {
                for pressed in [true, false] {
                    raw.events.push(Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            app.poll(ctx);
            ctx.run_ui(raw, |ui| app.show_browser(ui)).textures_delta.clear();
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn click_y(app: &App, row: usize) -> f32 {
        app.tree.top + (row as f32 + 0.5) * ROW
    }

    #[test]
    fn arrows_walk_and_fold_folders() {
        let dir = std::env::temp_dir().join(format!("blesk-tree-{}", std::process::id()));
        for d in ["a/a1", "a/a2", "b"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), dir.clone(), None);
        app.keep_settings = true;
        // The same folder `a` is in the tree twice.
        app.tree.places = vec![("A", dir.join("a")), ("Root", dir.clone())];
        app.tree.cursor = None;
        app.tree.reveal(&dir, &app.scanner);
        app.tree.dirty = true;
        app.tree.focused = true;
        press(&mut app, &ctx, None);
        let mut go = |key: Key, root: &str, path: &str, opened: bool| {
            press(&mut app, &ctx, Some(key));
            let want = Place { root: dir.join(root), path: dir.join(path) };
            let same = |p: &Path, q: &Path| p.components().eq(q.components());
            let c = app.tree.cursor.clone().unwrap();
            assert!(same(&c.root, &want.root) && same(&c.path, &want.path), "{key:?}: {c:?}");
            assert!(same(&app.folder, &c.path), "{key:?}: open {:?}", app.folder);
            assert_eq!(app.tree.open.contains(&c.path), opened, "{key:?}: {path}");
        };
        go(Key::ArrowRight, "", "", true); // unfolds
        go(Key::ArrowRight, "", "a", false); // to the first subfolder
        go(Key::ArrowDown, "", "b", false); // the second occurrence of `a` does not throw the selection up
        go(Key::ArrowUp, "", "a", false);
        go(Key::ArrowRight, "", "a", true);
        go(Key::ArrowDown, "", "a/a1", false);
        go(Key::ArrowDown, "", "a/a2", false);
        go(Key::ArrowLeft, "", "a", true); // to the parent
        go(Key::ArrowLeft, "", "a", false); // folds
        go(Key::ArrowLeft, "", "", true);
        go(Key::ArrowLeft, "", "", false);
        go(Key::ArrowUp, "a", "a", false);
        press(&mut app, &ctx, Some(Key::Tab));
        assert!(!app.tree.focused);
        // A click on the row "Root" (title, A, Root) gives the arrows to the tree.
        let at = pos2(120.0, click_y(&app, 2));
        for pressed in [true, false] {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
                ..Default::default()
            };
            raw.events.push(egui::Event::PointerMoved(at));
            raw.events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            ctx.run_ui(raw, |ui| app.show_browser(ui)).textures_delta.clear();
        }
        press(&mut app, &ctx, None);
        assert!(app.tree.focused, "the click did not give the arrows to the tree");
        assert!(app.folder.components().eq(dir.components()), "the click opened {:?}", app.folder);
        press(&mut app, &ctx, Some(Key::ArrowDown));
        assert!(app.folder.components().eq(dir.join("a").components()), "after the click {:?}", app.folder);
        press(&mut app, &ctx, Some(Key::Tab));
        press(&mut app, &ctx, Some(Key::Tab));
        assert!(app.tree.focused);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_remember_their_place() {
        let dir = std::env::temp_dir().join(format!("blesk-places-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        for n in 0..5 {
            std::fs::write(dir.join(format!("b/{n}.jpg")), [n]).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), dir.join("b"), None);
        app.keep_settings = true;
        press(&mut app, &ctx, None);
        app.choose(Some(3), false, false);
        app.go_up();
        press(&mut app, &ctx, None);
        assert_eq!(app.selected.and_then(|s| app.shown_folders.get(s)).map(|f| f.name.as_str()), Some("b"), "the folder one came from");
        app.go_back();
        press(&mut app, &ctx, None);
        assert_eq!(app.selected.and_then(|s| app.photo(s)).map(|i| i.name.as_str()), Some("3.jpg"));
        // A folder in Favorites is saved with the settings and stands among the first ones.
        app.pin(&dir.join("b"), true);
        app.tree.rebuild();
        let row = |app: &App| app.tree.rows.iter().position(|r| matches!(r, Row::Node { name, depth: 0, .. } if name == "b"));
        assert_eq!(row(&app), Some(1 + app.tree.places.len()));
        app.pin(&dir.join("b"), false);
        app.tree.rebuild();
        assert_eq!(row(&app), None);
        // The same from the menu under the right button, on the only disk in the tree.
        app.tree.set_volumes(vec![Folder { path: dir.clone(), ..app.shown_folders.first().cloned().unwrap_or_else(|| Folder { path: dir.clone(), name: "disk".into(), fold: "disk".into() }) }]);
        press(&mut app, &ctx, None);
        let last = app.tree.rows.iter().rposition(|r| matches!(r, Row::Node { depth: 0, .. })).unwrap();
        let at = pos2(120.0, click_y(&app, last));
        for (at, button) in [(at, egui::PointerButton::Secondary), (at + vec2(40.0, 18.0), egui::PointerButton::Primary)] {
            for pressed in [true, false] {
                let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))), ..Default::default() };
                raw.events = vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE }];
                ctx.run_ui(raw, |ui| app.show_browser(ui)).textures_delta.clear();
            }
            press(&mut app, &ctx, None);
        }
        assert_eq!(app.set.pins, [dir.clone()]);
        // Nothing stays hidden after one click.
        app.filter = crate::app::Filter::Edited;
        app.refresh();
        assert!(app.view.is_empty());
        app.show_all();
        assert_eq!(app.view.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Texts on screen after these events.
    fn seen(app: &mut App, ctx: &egui::Context, events: Vec<Event>) -> Vec<String> {
        app.poll(ctx);
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| app.show_browser(ui));
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(15));
        out.shapes.iter().filter_map(|s| if let Shape::Text(t) = &s.shape { Some(t.galley.text().to_owned()) } else { None }).collect()
    }

    #[test]
    fn day_shows_while_scrolling_and_settings_tell_the_room() {
        let dir = std::env::temp_dir().join(format!("blesk-days-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..120 {
            std::fs::write(dir.join(format!("{n}.jpg")), [n]).unwrap();
        }
        let ctx = egui::Context::default();
        let set = Settings { sort: crate::app::Sort::Modified, ..Settings::default() };
        let mut app = App::new(&ctx, set, dir.clone(), None);
        app.keep_settings = true;
        press(&mut app, &ctx, None);
        let today = crate::kit::date(app.view[0].modified);
        let today = today.rsplit_once(' ').unwrap().0;
        let day = |t: &[String]| t.iter().any(|t| t == today);
        assert!(!day(&seen(&mut app, &ctx, vec![])), "nothing moves yet");
        app.choose(Some(100), false, false);
        app.reveal = true;
        assert!((0..4).any(|_| day(&seen(&mut app, &ctx, vec![]))), "the day while the thumbnails move");
        std::thread::sleep(Duration::from_millis(1100));
        assert!(!day(&seen(&mut app, &ctx, vec![])), "and not after they stop");
        // The gear in the corner.
        let at = pos2(1200.0 - 22.0, 18.0);
        for pressed in [true, false] {
            seen(&mut app, &ctx, vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        assert!((0..60).any(|_| seen(&mut app, &ctx, vec![]).iter().any(|t| t.starts_with("Saved previews take"))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
