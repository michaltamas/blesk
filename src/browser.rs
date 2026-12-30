//! Browser: folders on the left, thumbnails or a list in the middle.
//! Only what is on screen is drawn, so the number of photos does not matter.

use crate::lang::{self, Lang, tr, trf};
use crate::app::{App, Filter, Offer, Sort, THUMB_MAX, THUMB_MIN};
use crate::decode::Kind;
use crate::kit::{self, ACCENT, BG, FOLDER, HOVER, Icon, LINE, PANEL, PICKED, RAISED, TEXT, WEAK, icon_button};
use crate::rating::Stars;
use crate::scan::Item;
use crate::thumbs::{LARGE_PX, THUMB_PX, Tier};
use eframe::egui::{
    self, Align, Align2, Color32, Frame, Key, Layout, Margin, Modifiers, Panel, Rect, ScrollArea,
    Sense, Stroke, StrokeKind, pos2, vec2,
};
use std::sync::Arc;

/// Thumbnails are also prepared this many points above and below the screen.
pub const AHEAD: f32 = 400.0;
const CONTENT: &str = crate::lang::mark("Finds a waterfall, a dog or a sign with a text even without keywords. Blesk looks at every photo once, in the background and only on this Mac.");
const GAP: f32 = 10.0;
const LABEL: f32 = 24.0;
const ROW: f32 = 30.0;
const HEAD: f32 = 26.0;

/// Can this Mac choose photos this way?
fn works(f: Filter) -> bool {
    match f {
        Filter::Best => crate::mac::system_version() >= 15,
        Filter::Hazy => crate::mac::system_version() >= 27 && crate::people::helper().is_some(),
        _ => true,
    }
}

impl App {
    pub fn show_browser(&mut self, ui: &mut egui::Ui) {
        self.browser_keys(ui.ctx());
        let bar = Frame::new().fill(PANEL).inner_margin(Margin::symmetric(10, 7));
        Panel::top("bar").frame(bar).show(ui, |ui| {
            self.navigation(ui);
            ui.add_space(1.0);
            self.controls(ui);
        });
        self.offer_bar(ui);
        self.search_bar(ui);
        Panel::bottom("status")
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(12, 5)))
            .show(ui, |ui| self.status_bar(ui));
        Panel::left("folders")
            .resizable(true)
            .default_size(240.0)
            .size_range(150.0..=520.0)
            .frame(Frame::new().fill(PANEL).inner_margin(Margin { top: 6, ..Margin::ZERO }))
            .show(ui, |ui| self.show_tree(ui));
        self.people_panel(ui);
        self.map_panel(ui);
        egui::CentralPanel::no_frame().frame(Frame::new().fill(BG)).show(ui, |ui| {
            if self.view.is_empty() && self.shown_folders.is_empty() {
                self.empty(ui);
            } else if self.set.grid {
                self.grid(ui);
            } else {
                self.list(ui);
            }
        });
    }

    /// One-time question whether photos from Finder should open in this app.
    fn offer_bar(&mut self, ui: &mut egui::Ui) {
        let offer = self.offer.lock().map_or(Offer::Hidden, |o| *o);
        let text = match offer {
            Offer::Hidden => return,
            Offer::Ask => tr("Open photos from Finder in Blesk? The button will also appear in Quick Look.").to_owned(),
            Offer::Working => tr("Setting up…").to_owned(),
            Offer::Done(0) => tr("Done, photos from Finder now open in Blesk.").to_owned(),
            Offer::Done(n) => trf(
                "macOS didn't switch some photo types ({}). In Finder: Get Info on a photo, Open with, Change All.",
                &[&n],
            ),
        };
        let fill = Color32::from_rgb(62, 48, 26);
        let frame = Frame::new().fill(fill).inner_margin(Margin::symmetric(12, 6));
        Panel::top("offer").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(text);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| match offer {
                    Offer::Ask => {
                        if ui.button(tr("No, thanks")).clicked() {
                            self.set.asked = true;
                            self.set_offer(Offer::Hidden);
                        }
                        if ui.button(tr("Yes, set up")).clicked() {
                            self.accept_offer(&ui.ctx().clone());
                        }
                    }
                    Offer::Done(_) => {
                        if ui.button(tr("Close")).clicked() {
                            self.set_offer(Offer::Hidden);
                        }
                    }
                    _ => {}
                });
            });
        });
    }

    /// The search goes only through the open folder; this offers what is below it.
    fn search_bar(&mut self, ui: &mut egui::Ui) {
        let typing = ui.ctx().text_edit_focused();
        if self.search.trim().is_empty() {
            // Not while typing, the search may be only rewritten.
            if self.deep_search && !typing {
                (self.deep, self.deep_search) = (false, false);
                self.rescan();
            }
            return;
        }
        let below = !self.deep && !self.folders.is_empty();
        let look = !self.set.content && (below || self.view.is_empty());
        if !below && !look && !self.deep_search {
            return;
        }
        let frame = Frame::new().fill(HOVER).inner_margin(Margin::symmetric(12, 5));
        Panel::top("search").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                let t = if self.deep { tr("Searching in this folder and everything below it") } else { tr("Searching only in this folder") };
                ui.label(egui::RichText::new(t).color(WEAK));
                if below && ui.button(tr("Search in subfolders too")).on_hover_text(tr("Shows matching photos from all nested folders. When you clear the search, everything returns as it was.")).clicked() {
                    (self.deep, self.deep_search) = (true, true);
                    self.rescan();
                }
                if look && ui.button(tr("Search by what is in the photos too")).on_hover_text(tr(CONTENT)).clicked() {
                    self.show_contents(true);
                }
            });
        });
    }

    fn navigation(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let (b, f) = (self.can_back(), self.can_forward());
            if icon_button(ui, Icon::Back, tr("Back"), false, b).clicked() {
                self.go_back();
            }
            if icon_button(ui, Icon::Forward, tr("Forward"), false, f).clicked() {
                self.go_forward();
            }
            let up = self.folder.parent().is_some();
            if icon_button(ui, Icon::Up, tr("Up one folder"), false, up).clicked() && up {
                self.go_up();
            }
            ui.add_space(8.0);

            let right = 390.0;
            let width = (ui.available_width() - right).max(80.0);
            ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
                self.path_bar(ui, width);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.settings_button(ui);
                let card = !self.cards.is_empty() && self.job.is_none();
                let color = if card { ACCENT } else { TEXT };
                let b = ui.add_enabled(self.job.is_none(), egui::Button::new(egui::RichText::new(tr("Import…")).color(color)));
                if b.on_hover_text(tr("Copies photos from a card into folders by date, with a backup (⌘I)")).clicked() {
                    self.start_import(&ui.ctx().clone());
                }
                if ui.button("?").on_hover_text(tr("Keyboard shortcuts")).clicked() {
                    self.help = true;
                }
                ui.add_space(4.0);
                if !self.search.is_empty()
                    && icon_button(ui, Icon::Close, tr("Clear search"), false, true).clicked()
                {
                    self.search.clear();
                    self.refresh();
                }
                let edit = egui::TextEdit::singleline(&mut self.search)
                    .hint_text(tr("Name, keyword, person, camera, lens"))
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(8, 5));
                let r = ui.add(edit);
                if r.changed() {
                    self.reset_scroll = true;
                    self.refresh();
                }
                if std::mem::take(&mut self.focus_search) {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.view.is_empty() {
                    self.choose(Some(self.shown_folders.len()), false, false);
                    self.tree.focused = false;
                }
            });
        });
    }

    /// The path in parts; each can be clicked.
    fn path_bar(&mut self, ui: &mut egui::Ui, width: f32) {
        let parts: Vec<_> = self.folder.ancestors().map(|p| p.to_owned()).collect();
        let name = |p: &std::path::Path| {
            p.file_name().map_or("/".to_owned(), |n| n.to_string_lossy().into_owned())
        };
        // We take from the end as many as fit.
        let mut used = 0.0;
        let mut show = Vec::new();
        for p in &parts {
            let n = name(p);
            let w = ui
                .fonts_mut(|f| f.layout_no_wrap(n.clone(), kit::font(13.0), TEXT).size().x)
                .min(260.0)
                + 28.0;
            if used + w > width && !show.is_empty() {
                break;
            }
            used += w;
            show.push((p.clone(), n, w));
        }
        let last = show.len();
        for (i, (p, n, w)) in show.into_iter().rev().enumerate() {
            let here = i + 1 == last;
            let (r, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
            if resp.hovered() && !here {
                ui.painter().rect_filled(r, 5.0, HOVER);
            }
            let color = if here { TEXT } else { WEAK };
            let t = r.with_max_x(r.right() - 14.0).shrink2(vec2(6.0, 0.0));
            kit::text_in(ui.painter(), t, Align2::LEFT_CENTER, &n, 13.0, color);
            if !here {
                let c = pos2(r.right() - 6.0, r.center().y);
                let pts = vec![c + vec2(-2.0, -3.5), c + vec2(1.5, 0.0), c + vec2(-2.0, 3.5)];
                ui.painter().add(egui::Shape::line(pts, Stroke::new(1.2, Color32::from_gray(95))));
                if resp.clicked() {
                    self.open_folder(p);
                    return;
                }
            }
        }
    }

    fn settings_button(&mut self, ui: &mut egui::Ui) {
        let b = icon_button(ui, Icon::Gear, tr("Settings"), false, true);
        egui::Popup::menu(&b).show(|ui| {
            ui.checkbox(&mut self.set.updates, tr("Tell me about new versions"))
                .on_hover_text(tr("Once a day Blesk looks on GitHub for a newer one. It sends nothing about you and installs nothing by itself."));
            if ui
                .checkbox(&mut self.set.learned, tr("Finest developing of RAW"))
                .on_hover_text(tr("More detail and less noise when zoomed in while editing and in exported photos, a bit slower. Needs macOS 27."))
                .changed()
            {
                crate::decode::LEARNED.store(self.set.learned, std::sync::atomic::Ordering::Relaxed);
            }
            let mut eyes = self.set.eyes;
            if ui
                .checkbox(&mut eyes, tr("Mark closed eyes in similar shots"))
                .on_hover_text(tr("Shots where somebody has closed eyes that are open in another shot of the series. Everything is found out on this Mac."))
                .changed()
            {
                self.show_eyes(eyes);
            }
            let mut content = self.set.content;
            if ui.checkbox(&mut content, tr("Search by what is in the photos")).on_hover_text(tr(CONTENT)).changed() {
                self.show_contents(content);
            }
            ui.separator();
            self.room.look(ui.ctx());
            if let Some((all, large)) = self.room.taken {
                ui.label(egui::RichText::new(trf("Saved previews take {}", &[&kit::bytes(all)])).size(12.0).color(WEAK))
                    .on_hover_text(tr("They make opening folders and photos fast. Above 4 GB the oldest are deleted by themselves."));
                if large > 0
                    && ui
                        .button(trf("Delete large previews ({})", &[&kit::bytes(large)]))
                        .on_hover_text(tr("Those of opened photos from a network disk. Your photos and edits stay as they are."))
                        .clicked()
                {
                    self.room.delete_large(ui.ctx());
                }
            }
            ui.separator();
            for (l, name) in Lang::ALL {
                if ui.selectable_label(self.set.lang == l, name).clicked() {
                    self.set_language(l);
                }
            }
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, Icon::Grid, tr("Thumbnails"), self.set.grid, true).clicked() {
                    self.set.grid = true;
                    self.reveal = true;
                }
                if icon_button(ui, Icon::List, tr("List"), !self.set.grid, true).clicked() {
                    self.set.grid = false;
                    self.reveal = true;
                }
                if icon_button(ui, Icon::Pin, tr("Map of places where the photos were taken"), self.map.is_some(), true).clicked() {
                    self.toggle_map();
                }
                if crate::people::helper().is_some() && icon_button(ui, Icon::Person, tr("People in the photos"), self.people.is_some(), true).clicked() {
                    self.toggle_people();
                }
            });
            ui.add_space(6.0);

            ui.label(egui::RichText::new(tr("Sort")).color(WEAK));
            let mut pick = None;
            egui::ComboBox::from_id_salt("sort")
                .selected_text(self.set.sort.label())
                .width(150.0)
                .height(400.0)
                .show_ui(ui, |ui| {
                    for (s, _, label) in Sort::ALL {
                        if ui.selectable_label(self.set.sort == s, tr(label)).clicked() {
                            pick = Some(s);
                        }
                    }
                });
            if let Some(s) = pick {
                let desc = if s == self.set.sort { self.set.desc } else { newest_first(s) };
                self.set_sort(s, desc);
            }
            let (icon, tip) = if self.set.desc {
                (Icon::Descending, tr("Descending (click for ascending)"))
            } else {
                (Icon::Ascending, tr("Ascending (click for descending)"))
            };
            let random = self.set.sort == Sort::Random;
            if icon_button(ui, icon, if random { tr("Shuffle again") } else { tip }, false, true).clicked() {
                self.set_sort(self.set.sort, !self.set.desc);
            }
            ui.add_space(6.0);

            ui.label(egui::RichText::new(tr("Show")).color(WEAK));
            let mut filter = self.filter;
            let now = Filter::ALL.iter().find(|f| f.0 == filter).map_or("", |f| tr(f.1));
            egui::ComboBox::from_id_salt("filter").selected_text(now).width(110.0).height(420.0).show_ui(ui, |ui| {
                for (f, label) in Filter::ALL.into_iter().filter(|f| works(f.0)) {
                    ui.selectable_value(&mut filter, f, tr(label));
                }
            });
            if filter != self.filter {
                self.filter = filter;
                if filter == Filter::Similar && !self.set.similar {
                    self.show_similar(true);
                }
                if filter == Filter::Best && !self.set.content {
                    self.show_contents(true);
                }
                self.reset_scroll = true;
                self.refresh();
            }
            let mut stars = self.stars;
            egui::ComboBox::from_id_salt("stars")
                .selected_text(stars_label(stars))
                .width(116.0)
                .height(420.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut stars, Stars::Any, stars_label(Stars::Any));
                    ui.separator();
                    for s in (1..=4).map(Stars::AtLeast) {
                        ui.selectable_value(&mut stars, s, stars_label(s));
                    }
                    ui.separator();
                    for s in (0..=5).map(Stars::Exactly) {
                        ui.selectable_value(&mut stars, s, stars_label(s));
                    }
                })
                .response
                .on_hover_text(tr("Filter by stars. Rate a photo with keys 0 to 5."));
            if stars != self.stars {
                self.stars = stars;
                self.reset_scroll = true;
                self.refresh();
            }
            if (self.filter != Filter::All || self.stars != Stars::Any) && icon_button(ui, Icon::Close, tr("Show all photos"), false, true).clicked() {
                self.show_all();
            }
            if ui
                .checkbox(&mut self.deep, tr("Include subfolders"))
                .on_hover_text(tr("Shows photos from all nested folders at once"))
                .changed()
            {
                self.deep_search = false;
                self.rescan();
            }
            if ui
                .checkbox(&mut self.set.pair, tr("RAW + JPG as one"))
                .on_hover_text(tr("A RAW and a JPG with the same name are shown, rated, renamed and deleted together"))
                .changed()
            {
                self.look_again();
                self.refresh();
            }

            let mut similar = self.set.similar;
            if ui
                .checkbox(&mut similar, tr("Similar shots##checkbox"))
                .on_hover_text(tr("Joins bursts and repeated shots. The C key compares them side by side."))
                .changed()
            {
                self.show_similar(similar);
                if !similar && self.filter == Filter::Similar {
                    self.filter = Filter::All;
                }
                self.refresh();
            }

            // In a narrow window the slider gives way, ⌘ with the wheel still works.
            if self.set.grid && ui.available_width() > 205.0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let c = Color32::from_gray(150);
                    let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                    ui.painter().rect_filled(Rect::from_center_size(r.center(), vec2(15.0, 12.0)), 2.0, c);
                    ui.spacing_mut().slider_width = 150.0;
                    let r = ui
                        .add(
                            egui::Slider::new(&mut self.set.thumb, THUMB_MIN..=THUMB_MAX)
                                .show_value(false)
                                .trailing_fill(true),
                        )
                        .on_hover_text(tr("Thumbnail size (also ⌘ and the mouse wheel)"));
                    if r.changed() {
                        self.reveal = true;
                    }
                    let (r, _) = ui.allocate_exact_size(vec2(12.0, 20.0), Sense::hover());
                    ui.painter().rect_filled(Rect::from_center_size(r.center(), vec2(8.0, 6.0)), 1.0, c);
                });
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(self.status()).size(12.0).color(WEAK));
            if self.picked.len() > 1 {
                let size: u64 = self.view.iter().filter(|i| self.picked.contains(&i.id)).map(|i| i.size).sum();
                let t = trf("Selected: {}", &[&lang::count(self.picked.len(), "photo|photos")]);
                ui.label(egui::RichText::new(format!("{t}  ·  {}", kit::bytes(size))).size(12.0).color(ACCENT));
            }
            self.import_status(ui);
            self.news(ui);
            if self.rejected > 0 {
                let t = trf("Clear away rejected ({})…", &[&self.rejected]);
                if ui.add(egui::Button::new(egui::RichText::new(t).size(12.0)).small()).clicked() {
                    self.clearing = Some(self.rejects());
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = if self.unsaved {
                    tr("The rating couldn't be saved to disk")
                } else if self.unreadable && !self.items.is_empty() {
                    tr("The disk isn't available, showing saved thumbnails")
                } else if self.scanning && !self.deep && !self.items.is_empty() {
                    tr("Checking for changes on the network disk…")
                } else if self.scanning {
                    tr("Searching folders…")
                } else if self.comparing_shots() {
                    tr("Looking for similar shots…")
                } else if self.indexing() {
                    tr("Reading photo details…")
                } else {
                    ""
                };
                let left = self.contents.left() + self.hazy.left;
                let looking = if busy.is_empty() && left > 0 { trf("Looking at what is in the photos, {} left", &[&left]) } else { String::new() };
                let busy = if looking.is_empty() { busy } else { &looking };
                if !busy.is_empty() {
                    ui.label(egui::RichText::new(busy).size(12.0).color(ACCENT));
                } else if let Some(i) = self.selected.and_then(|s| self.photo(s)) {
                    let t = format!("{}  ·  {}  ·  {}", i.name, kit::bytes(i.size), kit::date(i.modified));
                    ui.add(egui::Label::new(egui::RichText::new(t).size(12.0)).truncate());
                }
            });
        });
    }

    fn empty(&mut self, ui: &mut egui::Ui) {
        let text = if self.scanning {
            tr("Reading folder…")
        } else if self.unreadable {
            tr("This folder can't be opened. Check that the app is allowed to access it.")
        } else if !self.search.is_empty() {
            tr("No photo matches your search.")
        } else if self.map.is_some() {
            tr("No photo from this part of the map.")
        } else if self.filter == Filter::Best && self.contents.busy() {
            tr("Choosing the best photos…")
        } else if self.filter == Filter::Hazy && self.hazy.busy() {
            tr("Looking for smudges and haze…")
        } else if self.filter == Filter::Similar && self.comparing_shots() {
            tr("Looking for similar shots…")
        } else if self.items.is_empty() {
            tr("There are no photos in this folder. Pick another one on the left or drop it here.")
        } else {
            tr("No photo matches this filter.")
        };
        let r = ui.available_rect_before_wrap();
        kit::paint_folder(
            ui.painter(),
            Rect::from_center_size(r.center() - vec2(0.0, 44.0), vec2(64.0, 52.0)),
            Color32::from_gray(58),
        );
        ui.painter().text(r.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, text, kit::font(14.0), WEAK);
        let hiding = !self.search.is_empty() || self.filter != Filter::All || self.stars != Stars::Any;
        if hiding && !self.items.is_empty() {
            let b = Rect::from_center_size(r.center() + vec2(0.0, 46.0), vec2(170.0, 26.0));
            if ui.put(b, egui::Button::new(tr("Show all photos"))).clicked() {
                self.show_all();
            }
        }
    }

    /// The day of the first photo on screen while the thumbnails move, when they are sorted by time.
    fn day_bubble(&mut self, ui: &egui::Ui, r: Rect, top: f32, first: usize) {
        let (was, when) = self.moved;
        if was.is_nan() {
            // The first look at a folder is not a move.
            self.moved = (top, None);
        } else if (was - top).abs() > 0.5 {
            self.moved = (top, Some(std::time::Instant::now()));
        }
        let left: f32 = 1.0 - when.map_or(1.0, |t| t.elapsed().as_secs_f32());
        if left <= 0.0 {
            return;
        }
        let Some(i) = self.view.get(first) else { return };
        let day = match self.set.sort {
            Sort::Taken => self.meta.get(&i.id).and_then(|m| m.taken.as_deref()).map(kit::exif_date),
            Sort::Modified => Some(kit::date(i.modified)),
            Sort::Created => Some(kit::date(i.created)),
            Sort::Added => Some(kit::date(i.added)),
            _ => None,
        };
        let Some(day) = day.as_deref().and_then(|d| Some(d.rsplit_once(' ')?.0)) else { return };
        let fade = (left * 4.0).min(1.0);
        let p = ui.painter();
        let text = p.layout_no_wrap(day.to_owned(), kit::font(14.0), Color32::WHITE.gamma_multiply(fade));
        let b = Rect::from_min_size(pos2(r.right() - text.size().x - 42.0, r.top() + 10.0), text.size() + vec2(24.0, 12.0));
        p.rect_filled(b, 7.0, Color32::from_black_alpha((210.0 * fade) as u8));
        p.galley(b.min + vec2(12.0, 6.0), text, Color32::WHITE);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(if left > 0.25 { ((left - 0.25) * 1000.0) as u64 + 1 } else { 16 }));
    }

    // ------------------------------------------------------------ thumbnails

    fn grid(&mut self, ui: &mut egui::Ui) {
        let zoom = ui.input(|i| i.zoom_delta());
        if zoom != 1.0 && ui.rect_contains_pointer(ui.max_rect()) {
            self.set.thumb = (self.set.thumb * zoom).clamp(THUMB_MIN, THUMB_MAX);
            self.reveal = true;
        }
        let cell = self.set.thumb.round();
        let folders = self.shown_folders.len();
        let total = folders + self.view.len();
        let width = ui.available_width() - 14.0;
        let cols = (((width - GAP) / (cell + GAP)) as usize).max(1);
        // Free space is divided between the columns so that the grid reaches the edge.
        let step_x = (width - GAP) / cols as f32;
        let step_y = cell + LABEL + GAP;
        let rows = total.div_ceil(cols);
        self.columns = cols;

        let mut area = ScrollArea::vertical().id_salt("grid").auto_shrink([false, false]);
        let place = |s: usize| (GAP + (s / cols) as f32 * step_y, step_y);
        area = self.scroll_to(ui, area, "grid-view", rows as f32 * step_y + GAP, place);

        let ppp = ui.ctx().pixels_per_point();
        let tier = if cell * ppp > THUMB_PX as f32 * 1.15 { Tier::Large } else { Tier::Normal };
        debug_assert!(LARGE_PX > THUMB_PX);
        let mut open = None;
        let out = area.show_viewport(ui, |ui, vp| {
            let size = vec2(ui.available_width(), rows as f32 * step_y + GAP);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            let p = ui.painter().clone();
            let at = |q: egui::Pos2| {
                let d = q - rect.min - vec2(GAP, GAP);
                let (c, r) = ((d.x / step_x).floor(), (d.y / step_y).floor());
                let inside = d.x >= 0.0 && d.y >= 0.0 && (c as usize) < cols && d.x - c * step_x <= cell + 4.0;
                let i = r.max(0.0) as usize * cols + c.max(0.0) as usize;
                (inside && i < total).then_some(i)
            };
            let hover = resp.hover_pos().and_then(at);
            open = self.pointer(ui, &resp, resp.interact_pointer_pos().and_then(at));

            let row_of = |y: f32| ((y - GAP) / step_y).floor().max(0.0) as usize;
            let (first, last) = (row_of(vp.top()), (row_of(vp.bottom()) + 1).min(rows));
            for i in first * cols..(last * cols).min(total) {
                let min = rect.min
                    + vec2(GAP + (i % cols) as f32 * step_x, GAP + (i / cols) as f32 * step_y);
                let extra = ((step_x - GAP - cell) * 0.5).max(0.0);
                let r = Rect::from_min_size(min + vec2(extra, 0.0), vec2(cell, cell));
                let whole = r.with_max_y(r.bottom() + LABEL).expand2(vec2(3.0, 1.0));
                let chosen = self.chosen(i);
                let near = i.checked_sub(folders).and_then(|k| self.groups.get(&self.view[k].id)).copied();
                if let Some(g) = near {
                    // Neighbors from one group stand in a common frame. It stays open where the group goes on in another row.
                    let r = Rect::from_min_size(min - vec2(GAP * 0.5, 3.0), vec2(step_x, step_y - 4.0));
                    let same = |k: Option<usize>| k.and_then(|k| self.view.get(k)).and_then(|i| self.groups.get(&i.id)).is_some_and(|o| o.group == g.group);
                    let k = i - folders;
                    let (starts, ends) = (!same(k.checked_sub(1)), !same(Some(k + 1)));
                    group_frame(&p, r, group_color(g.group), starts, ends);
                }
                if chosen {
                    p.rect_filled(whole, 5.0, PICKED);
                }
                if self.selected == Some(i) {
                    if !chosen {
                        p.rect_filled(whole, 5.0, RAISED);
                    }
                    p.rect_stroke(whole, 5.0, Stroke::new(1.5, self.mark()), StrokeKind::Inside);
                } else if hover == Some(i) && !chosen {
                    p.rect_filled(whole, 5.0, HOVER);
                }
                let label = Rect::from_min_max(r.left_bottom() + vec2(4.0, 0.0), r.right_bottom() + vec2(-4.0, LABEL));
                if let Some(f) = self.shown_folders.get(i) {
                    kit::paint_folder(&p, r.shrink(cell * 0.2), FOLDER);
                    kit::text_in(&p, label, Align2::CENTER_CENTER, &f.name, 12.0, TEXT);
                } else {
                    let item = self.view[i - folders].clone();
                    let pic = self.paint_thumb(&p, r.shrink(5.0), &item, tier);
                    if item.kind == Kind::Video {
                        play_mark(&p, pic.center(), (cell / 11.0).clamp(7.0, 18.0));
                    }
                    if item.kind == Kind::Raw && cell >= 90.0 {
                        badge(&p, pic.shrink(4.0), self.pairs.get(&item.id).map(|j| j.ext.as_str()));
                    }
                    if let Some(g) = near.filter(|_| cell >= 90.0) {
                        let b = Rect::from_min_size(pic.right_bottom() - vec2(42.0, 22.0), vec2(38.0, 18.0));
                        p.rect_filled(b, 4.0, group_color(g.group));
                        p.text(b.center(), Align2::CENTER_CENTER, format!("{}/{}", g.at + 1, g.of), kit::font(12.0), Color32::from_gray(16));
                        if self.shut.contains(&item.id) {
                            closed_eye(&p, b.translate(vec2(-26.0, 0.0)).with_max_x(b.left() - 4.0));
                        }
                    }
                    let corner = pic.left_bottom() + vec2(3.0, -3.0);
                    kit::star_tag(&p, corner, self.stars_of(&item), (cell / 9.0).clamp(9.0, 16.0));
                    kit::flag_tag(&p, pic, self.ratings.flag(&item.path), (cell / 7.0).clamp(12.0, 24.0));
                    kit::label_strip(&p, pic, self.label_of(&item), 4.0);
                    kit::text_in(&p, label, Align2::CENTER_CENTER, &item.name, 12.0, TEXT);
                }
            }
            (vp.top(), vp.bottom())
        });
        self.remember_view(ui, "grid-view", &out, place);
        self.page = ((out.inner_rect.height() / step_y) as usize).max(1) * cols;

        // First the screen, then its surroundings in the direction of scrolling, down and up.
        let (top, bottom) = out.inner;
        let index = |y: f32| (((y - GAP) / step_y).max(0.0) as usize * cols).min(total);
        let (a, b) = (index(top), (index(bottom) + cols).min(total));
        self.day_bubble(ui, out.inner_rect, top, a.max(folders) - folders);
        let below = b..(index(bottom + AHEAD) + cols).clamp(b, total);
        let above = index((top - AHEAD).max(0.0)).min(a)..a;
        let list: Vec<_> = (a..b)
            .chain(below)
            .chain(above.rev())
            .filter_map(|i| self.view.get(i.checked_sub(folders)?))
            .map(|i| (i.clone(), tier))
            .collect();
        self.thumbs.want(list.into_iter());
        if let Some(i) = open {
            self.activate(i);
            ui.ctx().request_repaint();
        }
    }

    /// Draws a thumbnail and returns the space it really took.
    pub fn paint_thumb(&mut self, p: &egui::Painter, r: Rect, item: &Arc<Item>, tier: Tier) -> Rect {
        let empty = kit::fit(vec2(3.0, 2.0), r);
        if let Some((tex, size)) = self.thumbs.best(item.id, tier) {
            let pic = kit::fit(size, r);
            p.image(tex, pic, kit::FULL_UV, Color32::WHITE);
            return pic;
        }
        if self.thumbs.failed(item.id) {
            kit::paint_broken(p, r);
        } else {
            p.rect_filled(empty, 2.0, Color32::from_gray(33));
        }
        empty
    }

    // ------------------------------------------------------------ list

    fn list(&mut self, ui: &mut egui::Ui) {
        let folders = self.shown_folders.len();
        let total = folders + self.view.len();
        self.columns = 1;
        let full = ui.available_width();
        let cols = columns(full);

        // Header: a click sorts.
        let (head, resp) = ui.allocate_exact_size(vec2(full, HEAD), Sense::click());
        let p = ui.painter().clone();
        p.rect_filled(head, 0.0, PANEL);
        p.line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0, LINE));
        for (sort, label, x, w, right) in cols {
            if w <= 0.0 {
                continue;
            }
            let r = Rect::from_min_size(head.min + vec2(x, 0.0), vec2(w, HEAD));
            let on = self.set.sort == sort;
            let c = if on { ACCENT } else { WEAK };
            let align = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
            let tw = kit::text_in(&p, r, align, label, 12.0, c);
            if on {
                let cx = if right { r.right() - tw - 9.0 } else { r.left() + tw + 9.0 };
                let (o, k) = (pos2(cx, r.center().y), if self.set.desc { 1.0 } else { -1.0 });
                let pts = vec![o + vec2(-3.0, -1.5 * k), o + vec2(0.0, 1.8 * k), o + vec2(3.0, -1.5 * k)];
                p.add(egui::Shape::line(pts, Stroke::new(1.4, c)));
            }
            if resp.clicked() && resp.interact_pointer_pos().is_some_and(|q| r.expand(8.0).x_range().contains(q.x)) {
                let desc = if on { !self.set.desc } else { newest_first(sort) };
                self.set_sort(sort, desc);
                return;
            }
        }

        let mut area = ScrollArea::vertical().id_salt("list").auto_shrink([false, false]);
        let place = |s: usize| (s as f32 * ROW, ROW);
        area = self.scroll_to(ui, area, "list-view", total as f32 * ROW, place);
        let mut open = None;
        let out = area.show_viewport(ui, |ui, vp| {
            let size = vec2(ui.available_width(), total as f32 * ROW);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            let at = |q: egui::Pos2| {
                let i = ((q.y - rect.top()) / ROW).max(0.0) as usize;
                (i < total).then_some(i)
            };
            let hover = resp.hover_pos().and_then(at);
            open = self.pointer(ui, &resp, resp.interact_pointer_pos().and_then(at));
            let p = ui.painter().clone();
            let from = (vp.top() / ROW).max(0.0) as usize;
            let to = ((vp.bottom() / ROW) as usize + 1).min(total);
            for i in from..to {
                let r = Rect::from_min_size(
                    pos2(rect.left(), rect.top() + i as f32 * ROW),
                    vec2(rect.width(), ROW),
                );
                let chosen = self.chosen(i);
                if self.selected == Some(i) {
                    p.rect_filled(r, 0.0, if chosen { PICKED } else { RAISED });
                    p.rect_filled(r.with_max_x(r.left() + 3.0), 0.0, self.mark());
                } else if chosen {
                    p.rect_filled(r, 0.0, PICKED);
                } else if hover == Some(i) {
                    p.rect_filled(r, 0.0, HOVER);
                } else if i % 2 == 1 {
                    p.rect_filled(r, 0.0, Color32::from_gray(28));
                }
                let pic = Rect::from_min_size(r.min + vec2(12.0, 2.0), vec2(38.0, ROW - 4.0));
                let part = |k: usize| {
                    let (_, _, x, w, right) = cols[k];
                    let a = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
                    (Rect::from_min_size(r.min + vec2(x, 0.0), vec2(w, ROW)), a, w > 0.0)
                };
                let write = |k: usize, s: &str, c: Color32| {
                    let (r, a, on) = part(k);
                    if on {
                        kit::text_in(&p, r, a, s, 13.0, c);
                    }
                };
                if let Some(f) = self.shown_folders.get(i) {
                    kit::paint_folder(&p, pic.shrink2(vec2(4.0, 3.0)), FOLDER);
                    write(0, &f.name, TEXT);
                    write(1, tr("Folder"), WEAK);
                    continue;
                }
                let item = self.view[i - folders].clone();
                let small = self.paint_thumb(&p, pic, &item, Tier::Mini);
                kit::flag_tag(&p, small, self.ratings.flag(&item.path), 12.0);
                if let Some(c) = kit::label_color(self.label_of(&item)) {
                    p.rect_filled(Rect::from_min_size(r.min + vec2(5.0, 6.0), vec2(4.0, ROW - 12.0)), 1.5, c);
                }
                write(0, &item.name, TEXT);
                let raw = item.kind == Kind::Raw;
                let ext = item.ext.to_uppercase();
                write(1, &match self.pairs.get(&item.id) {
                    Some(j) => format!("{ext} + {}", j.ext.to_uppercase()),
                    None if raw => format!("{ext} · RAW"),
                    None => ext,
                }, WEAK);
                write(2, &kit::bytes(item.size), WEAK);
                if let Some(m) = self.meta.get(&item.id) {
                    if m.size[0] > 0 {
                        write(3, &format!("{} × {}", m.size[0], m.size[1]), WEAK);
                    }
                    if let Some(t) = &m.taken {
                        write(4, &kit::exif_date(t), WEAK);
                    }
                }
                write(5, &kit::date(item.modified), WEAK);
                let (b, _, on) = part(6);
                if on {
                    kit::paint_stars(&p, b.left_center(), self.stars_of(&item), 14.0);
                }
            }
            (from, to)
        });
        self.remember_view(ui, "list-view", &out, place);
        self.page = ((out.inner_rect.height() / ROW) as usize).max(1);
        let (a, b) = out.inner;
        self.day_bubble(ui, out.inner_rect, out.state.clamped_offset().y, a.max(folders) - folders);
        let extra = (AHEAD / ROW) as usize;
        let list: Vec<_> = (a..(b + extra).min(total))
            .chain(a.saturating_sub(extra)..a)
            .filter_map(|i| self.view.get(i.checked_sub(folders)?))
            .map(|i| (i.clone(), Tier::Mini))
            .collect();
        self.thumbs.want(list.into_iter());
        if let Some(i) = open {
            self.activate(i);
            ui.ctx().request_repaint();
        }
    }

    // ------------------------------------------------------------ shared

    /// Selection by click and the right-click menu. Returns the item to open.
    fn pointer(&mut self, ui: &egui::Ui, resp: &egui::Response, at: Option<usize>) -> Option<usize> {
        // Selection already on press, not only on release of the button.
        let pressed = ui.input(|i| i.pointer.any_pressed()) && resp.is_pointer_button_down_on();
        let (add, range, second) = ui.input(|i| (i.modifiers.command, i.modifiers.shift, i.pointer.secondary_down()));
        // A press has already been handled when its click comes, ⌘ would otherwise undo itself.
        let handled = !pressed && std::mem::take(&mut self.pressed);
        if pressed || resp.secondary_clicked() || (resp.clicked() && !handled) {
            self.pressed = pressed;
            if (second || resp.secondary_clicked()) && at.is_some_and(|i| self.chosen(i)) {
                // The menu belongs to the whole selection.
                self.selected = at;
            } else {
                self.choose(at, add, range);
            }
            self.menu_at = at;
            self.tree.focused = false;
        }
        let mut open = if resp.double_clicked() && !add && !range { at } else { None };
        if let Some(item) = self.menu_at.and_then(|i| self.photo(i)).cloned() {
            let mut act = None;
            resp.context_menu(|ui| act = self.photo_menu(ui, &item, false));
            if let Some(a) = act {
                self.perform(ui.ctx(), &item, a, None);
            }
        } else if let Some(i) = self.menu_at {
            if let Some(path) = self.shown_folders.get(i).map(|f| f.path.clone()) {
                resp.context_menu(|ui| {
                    if ui.button(tr("Open")).clicked() {
                        open = Some(i);
                        ui.close();
                    }
                    self.folder_menu(ui, &path);
                });
            }
        }
        open
    }

    /// Color of the selection; gray when the arrows currently belong to the folders on the left.
    fn mark(&self) -> Color32 {
        if self.tree.focused { Color32::from_gray(110) } else { ACCENT }
    }

    /// Scroll to the start or to the selection if it is not visible.
    fn scroll_to(
        &mut self,
        ui: &mut egui::Ui,
        area: ScrollArea,
        key: &str,
        content: f32,
        place: impl Fn(usize) -> (f32, f32),
    ) -> ScrollArea {
        let id = ui.make_persistent_id(key);
        let h = ui.available_height();
        let mut center = std::mem::take(&mut self.center);
        // When the window changes (also right after leaving full screen) the rows regroup:
        // a selection that was visible must stay visible.
        let layout = (self.columns, h.round() as i32);
        if std::mem::replace(&mut self.layout, layout) != layout && self.selected_visible {
            self.reveal = true;
            center = true;
        }
        if std::mem::take(&mut self.reset_scroll) {
            self.reveal = false;
            return area.vertical_scroll_offset(0.0);
        }
        if std::mem::take(&mut self.reveal)
            && let Some(s) = self.selected
        {
            let top = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
            if let Some(to) = scroll_target(top, h, content, place(s), center) {
                // Egui knows only the content bounds of the last frame. After a window change they differ and
                // scrolling past them would "bounce" back, so bouncing is off in this frame.
                ui.spacing_mut().scroll.kinetic.rubber_band = false;
                return area.vertical_scroll_offset(to);
            }
        }
        area
    }

    fn remember_view<R>(
        &mut self,
        ui: &egui::Ui,
        key: &str,
        out: &egui::scroll_area::ScrollAreaOutput<R>,
        place: impl Fn(usize) -> (f32, f32),
    ) {
        let id = ui.make_persistent_id(key);
        let (top, h) = (out.state.clamped_offset().y, out.inner_rect.height());
        ui.data_mut(|d| d.insert_temp(id, top));
        self.selected_visible = self.selected.is_some_and(|s| {
            let (y, step) = place(s);
            y >= top - 1.0 && y + step <= top + h + 1.0
        });
    }

    /// From now on the arrows belong to the photos.
    pub fn focus_photos(&mut self) {
        self.tree.focused = false;
        if self.selected.is_none() && !(self.view.is_empty() && self.shown_folders.is_empty()) {
            self.selected = Some(0);
            self.reveal = true;
        }
    }

    fn browser_keys(&mut self, ctx: &egui::Context) {
        let cmd = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if cmd(Key::F) {
            self.focus_search = true;
        }
        if cmd(Key::I) {
            self.start_import(ctx);
        }
        if cmd(Key::ArrowUp) {
            self.go_up();
            return;
        }
        for (k, f) in [(Key::Plus, 1.2), (Key::Equals, 1.2), (Key::Minus, 1.0 / 1.2)] {
            if cmd(k) {
                self.set.thumb = (self.set.thumb * f).clamp(THUMB_MIN, THUMB_MAX);
                self.reveal = true;
            }
        }
        if ctx.text_edit_focused() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.search.clear();
                self.refresh();
            }
            return;
        }
        if self.asking() || egui::Popup::is_any_open(ctx) {
            return;
        }
        // These work without a selected photo too.
        if !self.tree.focused {
            if cmd(Key::A) {
                self.choose_all();
            }
            if cmd(Key::Z) {
                self.undo(ctx);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.picked.clear();
            }
        }
        // While the arrows are in the folder tree, shortcuts do not concern photos.
        if !self.tree.focused
            && let Some(i) = self.selected.and_then(|s| self.photo(s)).cloned()
            && let Some(a) = self.photo_keys(ctx)
        {
            self.perform(ctx, &i, a, None);
            return;
        }
        // Tab switches between the folders on the left and the photos.
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            if self.tree.focused {
                self.focus_photos();
            } else {
                self.tree.focused = true;
            }
        }
        if self.tree.focused {
            self.tree_keys(ctx);
            if ctx.input(|i| i.key_pressed(Key::Backspace)) {
                self.go_up();
            }
            return;
        }
        let total = self.shown_folders.len() + self.view.len();
        let mut step = 0isize;
        let (cols, page) = (self.columns as isize, self.page as isize);
        ctx.input(|i| {
            let n = |k| i.num_presses(k) as isize;
            step = n(Key::ArrowDown) * cols - n(Key::ArrowUp) * cols
                + n(Key::PageDown) * page - n(Key::PageUp) * page;
            if self.set.grid {
                step += n(Key::ArrowRight) - n(Key::ArrowLeft);
            }
        });
        let (home, end, enter, up) = ctx.input(|i| {
            (
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Enter) || i.key_pressed(Key::Space),
                i.key_pressed(Key::Backspace),
            )
        });
        if total > 0 {
            let to = if home {
                Some(0)
            } else if end {
                Some(total - 1)
            } else if step != 0 {
                Some(match self.selected {
                    Some(s) => (s as isize + step).clamp(0, total as isize - 1) as usize,
                    None => 0,
                })
            } else {
                None
            };
            if to.is_some() {
                let shift = ctx.input(|i| i.modifiers.shift);
                self.choose(to, false, shift);
                self.reveal = true;
            }
            if enter && let Some(s) = self.selected {
                self.activate(s);
            }
        }
        if let Some(n) = kit::star_key(ctx)
            && let Some(i) = self.selected.and_then(|s| self.photo(s)).cloned()
        {
            let many = self.targets(&i);
            self.rate(&many, n);
        }
        if up {
            self.go_up();
        }
    }
}

/// Where to scroll the list so that the item is fully visible; `None` if it already is.
pub fn scroll_target(top: f32, h: f32, content: f32, (y, step): (f32, f32), center: bool) -> Option<f32> {
    if y >= top && y + step <= top + h {
        return None;
    }
    let to = if center {
        y + (step - h) * 0.5
    } else if y < top {
        y - 6.0
    } else {
        y + step + 6.0 - h
    };
    Some(to.min(content - h).max(0.0))
}

/// Two colors take turns, so that neighboring groups can be told apart.
fn group_color(n: u32) -> Color32 {
    if n % 2 == 0 { Color32::from_rgb(88, 178, 212) } else { Color32::from_rgb(178, 146, 236) }
}

fn group_frame(p: &egui::Painter, r: Rect, c: Color32, starts: bool, ends: bool) {
    let round = |on: bool| if on { 7 } else { 0 };
    let corners = egui::CornerRadius { nw: round(starts), sw: round(starts), ne: round(ends), se: round(ends) };
    p.rect_filled(r, corners, BG.lerp_to_gamma(c, 0.2));
    // The open side is drawn outside of the visible part.
    let whole = Rect::from_x_y_ranges(
        if starts { r.left() } else { r.left() - 20.0 }..=if ends { r.right() } else { r.right() + 20.0 },
        r.y_range(),
    );
    p.with_clip_rect(r.intersect(p.clip_rect())).rect_stroke(whole, corners, Stroke::new(2.0, c), StrokeKind::Inside);
}

/// Dates and sizes are usually searched from the newest and the largest.
pub fn newest_first(s: Sort) -> bool {
    !matches!(s, Sort::Name | Sort::Type | Sort::Random)
}

fn play_mark(p: &egui::Painter, o: egui::Pos2, r: f32) {
    p.circle_filled(o, r * 1.5, Color32::from_black_alpha(140));
    let v = vec![o + vec2(-r * 0.45, -r * 0.7), o + vec2(r * 0.8, 0.0), o + vec2(-r * 0.45, r * 0.7)];
    p.add(egui::Shape::convex_polygon(v, TEXT, Stroke::NONE));
}

/// `with` is the extension of the other file from the same shutter press.
fn badge(p: &egui::Painter, r: Rect, with: Option<&str>) {
    let text = with.map_or("RAW".to_owned(), |e| format!("RAW + {}", e.to_uppercase()));
    let w = if with.is_some() { 64.0 } else { 31.0 };
    let b = Rect::from_min_size(r.right_top() - vec2(w, 0.0), vec2(w, 15.0));
    p.rect_filled(b, 3.0, Color32::from_black_alpha(165));
    p.text(b.center(), Align2::CENTER_CENTER, text, kit::font(9.5), ACCENT);
}

/// An eye that is closed: the lid and lashes.
fn closed_eye(p: &egui::Painter, r: Rect) {
    p.rect_filled(r, 3.0, Color32::from_black_alpha(165));
    let st = Stroke::new(1.4, kit::REJECTED);
    let at = |x: f32| r.center() + vec2(x, 1.5 - x * x * 0.08);
    p.add(egui::Shape::line((-6..=6).map(|x| at(x as f32)).collect(), st));
    for x in [-4.0f32, 0.0, 4.0] {
        p.line_segment([at(x), at(x) + vec2(x * 0.3, 3.0)], st);
    }
}

pub fn stars_label(s: Stars) -> String {
    let row = |n: u8| "★".repeat(n as usize);
    match s {
        Stars::Any => tr("Any stars").into(),
        Stars::AtLeast(n) => trf("{} and up", &[&row(n)]),
        Stars::Exactly(0) => tr("No stars").into(),
        Stars::Exactly(n) => trf("only {}", &[&row(n)]),
    }
}

type Column = (Sort, &'static str, f32, f32, bool);

/// Columns of the list; the less important ones hide in a narrow window.
fn columns(full: f32) -> [Column; 7] {
    let wants = [
        (Sort::Type, tr("Type"), 86.0, false, 420.0),
        (Sort::Size, tr("Size"), 76.0, true, 520.0),
        (Sort::Pixels, tr("Dimensions"), 100.0, true, 820.0),
        (Sort::Taken, tr("Taken"), 132.0, true, 680.0),
        (Sort::Modified, tr("Modified"), 132.0, true, 600.0),
        (Sort::Rating, tr("Stars"), 84.0, false, 480.0),
    ];
    let shown = |min: f32| full >= min;
    let used: f32 = wants.iter().filter(|w| shown(w.4)).map(|w| w.2 + 18.0).sum();
    let name = (full - used - 58.0 - 18.0).max(60.0);
    let mut out = [(Sort::Name, tr("Name"), 58.0, name, false); 7];
    let mut x = 58.0 + name + 18.0;
    for (slot, (s, label, w, right, min)) in out[1..].iter_mut().zip(wants) {
        let w = if shown(min) { w } else { 0.0 };
        *slot = (s, label, x, w, right);
        if w > 0.0 {
            x += w + 18.0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_item_is_scrolled_into_view() {
        let to = |y, center| scroll_target(1000.0, 500.0, 9000.0, (y, 100.0), center);
        assert_eq!(to(1200.0, true), None);
        assert_eq!(to(5000.0, true), Some(4800.0));
        assert_eq!(to(1450.0, false), Some(1056.0));
        assert_eq!(to(900.0, false), Some(894.0));
        // At the start and at the end it does not scroll past the edge.
        assert_eq!(to(0.0, true), Some(0.0));
        assert_eq!(to(8900.0, true), Some(8500.0));
        assert_eq!(scroll_target(50.0, 500.0, 300.0, (0.0, 100.0), true), Some(0.0));
    }
}
