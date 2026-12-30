//! Full screen photo: arrows, zoom and the filmstrip at the bottom edge.

use crate::lang::{self, mark, tr};
use crate::actions::{Act, First, Zoom};
use crate::app::App;
use crate::decode::Kind;
use crate::editor::{self, Editor, End};
use crate::rating::Flag;
use crate::compare::Marked;
use crate::kit::{self, ACCENT, Icon, TEXT, WEAK, icon_button};
use crate::thumbs::Tier;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Event, Id, Key, MouseWheelUnit, Pos2, Rect, Sense, Stroke,
    StrokeKind, TouchPhase, UiBuilder, Vec2, pos2, vec2,
};
use std::time::{Duration, Instant};

// One notch of the wheel; finer with Shift.
const WHEEL_IN: f32 = 1.333;
const WHEEL_OUT: f32 = 0.75;
const FINE_IN: f32 = 1.1;
const FINE_OUT: f32 = 0.94;
/// After three seconds of rest the cursor and the caption disappear.
const HIDE_AFTER: Duration = Duration::from_secs(3);
/// Height of the filmstrip in points.
pub const STRIPS: [(f32, &str); 3] = [(32.0, mark("Small")), (64.0, mark("Medium")), (128.0, mark("Large"))];
const STRIP_HEAD: f32 = 34.0;
const MAX_ZOOM: f32 = 16.0;

pub struct Viewer {
    pub index: usize,
    dir: isize,
    /// Display pixels per photo pixel; `None` is the whole photo on screen.
    pub zoom: Option<f32>,
    /// Offset of the photo center from the center of the area.
    pan: Vec2,
    moved: Instant,
    pub strip_pinned: bool,
    strip_seen: Option<Instant>,
    /// How far the strip is moved by hand from the open photo.
    strip_shift: f32,
    strip_at: f32,
    pub info: bool,
    swipe: f32,
    swiped: bool,
    notch: f32,
    fresh: bool,
    /// Stars just given are shown on the photo for a moment.
    rated: Option<Instant>,
    /// The last decision to keep or reject.
    flagged: Option<(Instant, Flag)>,
    labelled: Option<Instant>,
    /// What is marked on the photo.
    pub mark: Option<Marked>,
    /// Zoom stays when moving to another photo.
    hold: bool,
    editor: Option<Box<Editor>>,
    /// Editing should open at the next drawing.
    edit: Option<First>,
    /// Slideshow: when the present photo appeared.
    slides: Option<Instant>,
    /// While the slideshow runs, the display does not go to sleep.
    awake: Option<std::process::Child>,
    /// The video being played and which one it is.
    film: Option<(u64, crate::native::Player)>,
}

/// How long one photo stays in the slideshow.
const SLIDE: Duration = Duration::from_secs(4);

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop_slides();
    }
}

impl Viewer {
    pub fn new(index: usize) -> Self {
        Self {
            index,
            dir: 1,
            zoom: None,
            pan: Vec2::ZERO,
            moved: Instant::now(),
            strip_pinned: false,
            strip_seen: None,
            strip_shift: 0.0,
            strip_at: index as f32,
            info: false,
            swipe: 0.0,
            swiped: false,
            notch: crate::mac::notch_height(),
            fresh: true,
            rated: None,
            flagged: None,
            labelled: None,
            mark: None,
            hold: false,
            editor: None,
            edit: None,
            slides: None,
            awake: None,
            film: None,
        }
    }

    pub fn editing(&self) -> bool {
        self.editor.is_some() || self.edit.is_some()
    }

    /// After a decision the next photo comes; the decision stays on screen for a moment.
    pub fn decided(&mut self, f: Flag, total: usize) {
        if f != Flag::None {
            self.step(1, total);
        }
        self.flagged = Some((Instant::now(), f));
    }

    pub fn go(&mut self, to: usize, total: usize) {
        let to = to.min(total.saturating_sub(1));
        if to != self.index {
            self.dir = if to > self.index { 1 } else { -1 };
            self.index = to;
            (self.rated, self.labelled) = (None, None);
            if !self.hold || self.slides.is_some() {
                self.zoom = None;
                self.pan = Vec2::ZERO;
            }
            self.strip_shift = 0.0;
        }
    }

    /// Has the open editing finished computing?
    pub fn drawn(&self) -> bool {
        self.edit.is_none() && self.editor.as_ref().is_none_or(|e| e.done())
    }

    #[cfg(test)]
    pub fn editor(&mut self) -> Option<&mut Editor> {
        self.editor.as_deref_mut()
    }

    /// The video stops; the picture from its beginning is shown again.
    pub fn stop_film(&mut self) {
        self.film = None;
    }

    pub fn start_edit(&mut self, first: First) {
        self.stop_film();
        self.stop_slides();
        self.edit = Some(first);
    }

    pub fn toggle_slides(&mut self) {
        if self.slides.is_some() {
            self.stop_slides();
            return;
        }
        self.slides = Some(Instant::now());
        self.strip_pinned = false;
        let me = std::process::id().to_string();
        self.awake = std::process::Command::new("/usr/bin/caffeinate").args(["-d", "-w", &me]).spawn().ok();
    }

    fn stop_slides(&mut self) {
        self.slides = None;
        if let Some(mut c) = self.awake.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn step(&mut self, by: isize, total: usize) {
        self.go(self.index.saturating_add_signed(by), total);
    }

    /// Zooms so that the point under the cursor stays in place.
    fn zoom_at(&mut self, to: f32, now: f32, fit: f32, at: Vec2) {
        let to = to.min(MAX_ZOOM);
        if to <= fit * 1.001 {
            self.zoom = None;
            self.pan = Vec2::ZERO;
        } else {
            self.pan = at - (at - self.pan) * (to / now);
            self.zoom = Some(to);
        }
    }
}

/// Scale at which the whole photo is visible. Small pictures are not enlarged over their actual size.
fn fit_zoom(size: Vec2, area: Vec2) -> f32 {
    (area.x / size.x).min(area.y / size.y).min(1.0)
}

/// The photo cannot be dragged off the screen.
fn clamp_pan(pan: Vec2, shown: Vec2, area: Vec2) -> Vec2 {
    let m = ((shown - area) * 0.5).max(Vec2::ZERO);
    vec2(pan.x.clamp(-m.x, m.x), pan.y.clamp(-m.y, m.y))
}

/// Neighbors in the order they should be prepared: next, previous, two ahead…
fn neighbours(index: usize, dir: isize, count: usize, total: usize) -> Vec<usize> {
    let mut out = vec![index];
    let mut far = 1isize;
    while out.len() <= count && far as usize <= total {
        for d in [dir * far, -dir * far] {
            if let Some(i) = index.checked_add_signed(d).filter(|i| *i < total)
                && out.len() <= count
            {
                out.push(i);
            }
        }
        far += 1;
    }
    out
}

impl App {
    pub fn show_viewer(&mut self, ui: &mut egui::Ui, target: u32) {
        let ctx = ui.ctx().clone();
        let total = self.view.len();
        let whole = ui.max_rect();
        let Some(mut v) = self.viewer.take() else { return };
        let ppp = ctx.pixels_per_point();
        v.hold = self.set.hold;
        ui.painter().rect_filled(whole, 0.0, Color32::from_gray(12));
        // In full screen the picture starts below the camera housing.
        let top = if self.shot.is_none() || self.try_full { v.notch } else { 0.0 };
        let area = whole.with_min_y(whole.top() + top);
        if let (Some(first), Some(item)) = (v.edit.take(), self.view.get(v.index)) {
            let mut e = Editor::new(item.clone(), target, first, &ctx);
            if let Some(s) = &self.demo_edit {
                editor::demo(&mut e, s);
            }
            v.editor = Some(Box::new(e));
        }
        if let Some(mut e) = v.editor.take() {
            match self.show_editor(ui, &mut e, area, v.index) {
                End::Stay => v.editor = Some(e),
                End::Close => v.moved = Instant::now(),
                End::Step(by) => {
                    let was = v.index;
                    v.step(by, total);
                    // There is nowhere to go at the end of the list, editing stays open.
                    if v.index == was {
                        v.editor = Some(e);
                    } else {
                        v.edit = Some(First::None);
                    }
                }
            }
            if v.editor.is_none() {
                ctx.request_repaint();
            }
            self.viewer = Some(v);
            return;
        }
        let resp = ui.interact(whole, Id::unique("photo"), Sense::click_and_drag());
        // A menu or a window with text has the keys for itself.
        let busy = self.asking() || egui::Popup::is_any_open(&ctx);
        let mut act = if busy { None } else { self.photo_keys(&ctx) };

        // ---------------------------------------------------- keys
        let mut close = false;
        let mut key_zoom = 0;
        let mut play = false;
        let mut exact = None;
        ctx.input(|i| {
            if i.pointer.delta() != Vec2::ZERO || i.pointer.any_down() {
                v.moved = Instant::now();
            }
            if busy {
                return;
            }
            let n = |k| i.num_presses(k) as isize;
            let film = self.view.get(v.index).is_some_and(|i| i.kind == Kind::Video);
            play = film && i.key_pressed(Key::Space);
            let next = n(Key::ArrowRight) + n(Key::ArrowDown) + n(Key::PageDown) + if film { 0 } else { n(Key::Space) };
            let prev = n(Key::ArrowLeft) + n(Key::ArrowUp) + n(Key::PageUp) + n(Key::Backspace);
            if next != prev {
                v.step(next - prev, total);
            }
            if i.key_pressed(Key::Home) {
                v.go(0, total);
            }
            if i.key_pressed(Key::End) {
                v.go(total, total);
            }
            close = i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter);
            for e in &i.events {
                // "+" in the top row of a Slovak keyboard is the digit one, so a star.
                if let Event::Key { key, physical_key, pressed: true, .. } = e
                    && *physical_key != Some(Key::Num1)
                {
                    key_zoom += match key {
                        Key::Plus | Key::Equals => 1,
                        Key::Minus => -1,
                        _ => 0,
                    };
                }
            }
            if i.key_pressed(Key::Z) {
                exact = Some(if v.zoom.is_some() { 0.0 } else { 1.0 });
            }
            if i.key_pressed(Key::I) {
                v.info = !v.info;
            }
            if i.key_pressed(Key::T) {
                v.strip_pinned = !v.strip_pinned;
            }
            if i.key_pressed(Key::K) {
                act = Some(Act::Hold);
            }
            for (k, m) in [(Key::F, Marked::Focus), (Key::J, Marked::Lost)] {
                if i.key_pressed(k) && !i.modifiers.command {
                    act = Some(Act::Mark(m));
                }
            }
            if i.key_pressed(Key::S) {
                act = Some(Act::Slides);
            }
        });
        if close && v.slides.is_some() {
            v.stop_slides();
            close = false;
        }

        // ---------------------------------------------------- filmstrip
        let strip_h = self.set.strip + STRIP_HEAD + 14.0;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let slide_id = Id::unique("strip-slide");
        let was = ctx.animate_bool_with_time(slide_id, v.strip_seen.is_some() || v.strip_pinned, 0.13);
        // It opens at the bottom edge and stays open while the mouse is over it.
        let zone = if was > 0.0 { strip_h + 12.0 } else { (whole.height() * 0.09).clamp(48.0, 100.0) };
        let near = pointer.is_some_and(|q| q.y > whole.bottom() - zone) && !resp.dragged();
        if near {
            v.strip_seen = Some(Instant::now());
        } else if v.strip_seen.is_some_and(|t| t.elapsed() > Duration::from_millis(350)) {
            v.strip_seen = None;
        } else if v.strip_seen.is_some() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let strip = Rect::from_min_max(
            pos2(whole.left(), whole.bottom() - strip_h * was),
            pos2(whole.right(), whole.bottom() + strip_h * (1.0 - was)),
        );
        let over_strip = was > 0.0 && pointer.is_some_and(|q| strip.contains(q));

        let Some(item) = self.view.get(v.index).cloned() else {
            self.viewer = Some(v);
            self.close_viewer();
            return;
        };

        if let Some(t) = v.slides {
            // We wait for a photo that is not read yet.
            let ready = self.loader.slot(item.id).is_some_and(|s| s.sharp);
            if t.elapsed() >= SLIDE && ready {
                v.slides = Some(Instant::now());
                if v.index + 1 < total { v.step(1, total) } else { v.go(0, total) }
                self.viewer = Some(v);
                ctx.request_repaint();
                return;
            }
            ctx.request_repaint_after(SLIDE.saturating_sub(t.elapsed()).max(Duration::from_millis(50)));
        }
        if let Some(n) = kit::star_key(&ctx).filter(|_| !busy) {
            self.rate(&[item.clone()], n);
            v.rated = Some(Instant::now());
        }

        // ---------------------------------------------------- dimensions
        let thumb = self.thumbs.best(item.id, Tier::Large);
        let slot = self.loader.slot(item.id);
        let preview = slot.and_then(|s| s.preview.as_ref()).map(|t| (t.id(), t.resolution_vec2()));
        let failed = slot.is_some_and(|s| s.failed);
        let known = slot.map(|s| s.size).filter(|s| s[0] > 0);
        let shape = preview.or(thumb).map(|t| t.1);
        let size = match (known, shape) {
            (Some(s), _) => vec2(s[0] as f32, s[1] as f32),
            // Until the real dimensions are known, the aspect ratio of the thumbnail is enough.
            (None, Some(t)) => t * (6000.0 / t.max_elem()),
            _ => vec2(6000.0, 4000.0),
        };
        let fit = fit_zoom(size, area.size() * ppp);

        // ---------------------------------------------------- mouse
        let now = v.zoom.unwrap_or(fit);
        let mouse = pointer.unwrap_or(area.center()) - area.center();
        let mut wanted = now;
        let mut at = mouse;
        let mut strip_scroll = 0.0;
        let mut turn = 0isize;
        ctx.input(|i| {
            for e in &i.events {
                let Event::MouseWheel { unit, delta, modifiers, phase, .. } = e else { continue };
                if *phase == TouchPhase::Start {
                    v.swipe = 0.0;
                    v.swiped = false;
                }
                if over_strip {
                    let k = if *unit == MouseWheelUnit::Point { 1.0 } else { 60.0 };
                    strip_scroll -= (delta.x + delta.y) * k;
                } else if modifiers.command {
                    // Zooming with ⌘ is handled by the shared value below.
                } else if *unit != MouseWheelUnit::Point {
                    let d = delta.y + if modifiers.shift { delta.x } else { 0.0 };
                    if d != 0.0 {
                        wanted *= match (d > 0.0, modifiers.shift) {
                            (true, false) => WHEEL_IN,
                            (false, false) => WHEEL_OUT,
                            (true, true) => FINE_IN,
                            (false, true) => FINE_OUT,
                        };
                    }
                } else if v.zoom.is_some() {
                    v.pan += *delta;
                } else {
                    // A sideways drag with two fingers goes to the neighboring photo, once per drag.
                    v.swipe += delta.x;
                    if v.swipe.abs() > 60.0 && !v.swiped {
                        v.swiped = true;
                        turn = if v.swipe < 0.0 { 1 } else { -1 };
                    }
                }
            }
            if !over_strip {
                wanted *= i.zoom_delta();
            }
        });
        if key_zoom != 0 {
            wanted *= 1.25f32.powi(key_zoom as i32);
            at = Vec2::ZERO;
        }
        if let Some(z) = exact {
            wanted = z;
        }
        resp.context_menu(|ui| {
            if let Some(a) = self.photo_menu(ui, &item, true) {
                act = Some(a);
            }
        });
        if self.demo_menu {
            egui::Area::new(Id::unique("demo-menu")).fixed_pos(pos2(420.0, 60.0)).show(&ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| self.photo_menu(ui, &item, true));
            });
        }
        match act {
            Some(Act::Zoom(z)) => {
                at = Vec2::ZERO;
                wanted = match z {
                    Zoom::Fit => 0.0,
                    Zoom::Fill => (area.width() * ppp / size.x).max(area.height() * ppp / size.y),
                    Zoom::Exact => 1.0,
                };
            }
            Some(Act::Undo) => {
                self.viewer = Some(v);
                self.undo(&ctx);
                ctx.request_repaint();
                return;
            }
            Some(Act::Compare) => {
                self.viewer = Some(v);
                self.start_compare(&ctx, &item);
                ctx.request_repaint();
                return;
            }
            // Sorting and filtering change the list, the photo must be open meanwhile.
            Some(Act::Sort(s)) => {
                self.viewer = Some(v);
                self.set_sort(s, crate::browser::newest_first(s));
                ctx.request_repaint();
                return;
            }
            Some(Act::Filter(s)) => {
                self.viewer = Some(v);
                self.stars = s;
                self.refresh();
                if self.viewer.is_none() {
                    self.say(tr("No photo matches this filter."));
                }
                ctx.request_repaint();
                return;
            }
            Some(a) => {
                if matches!(a, Act::Label(_)) {
                    v.labelled = Some(Instant::now());
                }
                self.perform(&ctx, &item, a, Some(&mut v));
                ctx.request_repaint();
            }
            None => {}
        }
        if turn != 0 {
            v.step(turn, total);
        }
        if resp.double_clicked() && !over_strip {
            close = true;
        }
        if close {
            self.viewer = Some(v);
            self.close_viewer();
            ctx.request_repaint();
            return;
        }
        if item.id != self.view[v.index].id {
            // We moved to another photo; redraw with it at once.
            self.viewer = Some(v);
            ctx.request_repaint();
            return;
        }
        if wanted != now {
            // With a small picture 100 % may be exactly the whole photo.
            v.zoom_at(wanted, now, fit, at);
        }
        if resp.dragged() && v.zoom.is_some() {
            v.pan += resp.drag_delta();
        }

        // ---------------------------------------------------- picture
        let zoom = v.zoom.unwrap_or(fit);
        let shown = size * zoom / ppp;
        let pan = clamp_pan(v.pan, shown, area.size());
        // With the zoom kept, an estimated size must not move the place being compared.
        if known.is_some() || !v.hold {
            v.pan = pan;
        }
        let photo = Rect::from_center_size(area.center() + pan, shown);
        let p = ui.painter_at(area);
        let ready = preview.or(thumb);
        if let Some((tex, _)) = ready {
            p.image(tex, photo, kit::FULL_UV, Color32::WHITE);
        } else if failed {
            kit::paint_broken(&p, Rect::from_center_size(area.center(), vec2(150.0, 150.0)));
            p.text(
                area.center() + vec2(0.0, 80.0),
                Align2::CENTER_CENTER,
                tr("This photo couldn't be read."),
                kit::font(14.0),
                WEAK,
            );
        }
        if v.film.as_ref().is_some_and(|f| f.0 != item.id) {
            v.stop_film();
        }
        if item.kind == Kind::Video {
            let o = area.center();
            if v.film.is_none() {
                p.circle_filled(o, 38.0, Color32::from_black_alpha(150));
                p.add(egui::Shape::convex_polygon(vec![o + vec2(-11.0, -17.0), o + vec2(19.0, 0.0), o + vec2(-11.0, 17.0)], TEXT, Stroke::NONE));
                play |= resp.clicked() && pointer.is_some_and(|q| q.distance(o) < 60.0);
            }
            match &v.film {
                Some((_, f)) if play => f.toggle(),
                None if play => {
                    v.film = crate::native::Player::new(&item.path).map(|f| (item.id, f));
                    if v.film.is_none() {
                        self.say(tr("macOS can't play this video"));
                    }
                }
                _ => {}
            }
            if let Some((_, f)) = &mut v.film {
                // Other things drawn by the app would be under the video, so it makes room for them.
                let mut room = area.with_max_y(area.bottom().min(strip.top()));
                if v.info {
                    room.min.x += 360.0;
                    room.min.y += 40.0;
                }
                let fit = size * (room.width() / size.x).min(room.height() / size.y);
                f.place((!busy).then(|| Rect::from_center_size(room.center(), fit)));
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
        // Full resolution only when it can really be seen on screen.
        let have = preview.map_or(0.0, |t| t.1.max_elem());
        let full = v.zoom.is_some() && size.max_elem() * zoom > have * 1.05;
        let mut loading = !failed && ready.is_none();
        if let Some(s) = self.loader.slot(item.id) {
            if full {
                for t in &s.tiles {
                    let r = Rect::from_min_max(
                        photo.min + t.part.min.to_vec2() * photo.size(),
                        photo.min + t.part.max.to_vec2() * photo.size(),
                    );
                    if r.intersects(area) {
                        p.image(t.tex.id(), r, t.uv, Color32::WHITE);
                    }
                }
            }
            loading |= !s.sharp || (full && !s.full_done);
        }

        if let Some((key, px)) = self.new_marks.take() {
            let tex = px.map(|p| ctx.load_texture("m", egui::ColorImage::new(p.size, p.px), egui::TextureOptions::LINEAR));
            self.marks = Some((key, tex));
        }
        if let Some(m) = v.mark
            && !loading
            && let Some(tex) = self.marks_for(&ctx, &item, m)
        {
            p.image(tex, photo, kit::FULL_UV, Color32::WHITE);
        }

        // ---------------------------------------------------- loading
        let near: Vec<_> = neighbours(v.index, v.dir, self.loader.ahead, total)
            .into_iter()
            .filter_map(|i| self.view.get(i).cloned())
            .collect();
        if let Some(t) = self.loader.want(&near, target, full, v.info) {
            ctx.request_repaint_after(t);
        }

        // ---------------------------------------------------- caption
        let idle = v.moved.elapsed() > HIDE_AFTER;
        if !idle {
            ctx.request_repaint_after(HIDE_AFTER);
        }
        let show = ctx.animate_bool_with_time(Id::unique("viewer-head"), !idle || v.fresh, 0.2);
        v.fresh = false;
        let head = Rect::from_min_size(area.min, vec2(area.width(), 40.0));
        if show > 0.0 {
            let p = ui.painter();
            p.rect_filled(head, 0.0, Color32::from_black_alpha((150.0 * show) as u8));
            let mut kid = ui.new_child(UiBuilder::new().max_rect(head.shrink2(vec2(8.0, 7.0))));
            kid.multiply_opacity(show);
            let (mut back, mut rate, mut label) = (false, None, None);
            kid.horizontal(|ui| {
                back = icon_button(ui, Icon::Back, tr("Back to the browser (Esc)"), false, true).clicked();
                if icon_button(ui, Icon::Info, tr("Photo details (I)"), v.info, true).clicked() {
                    v.info = !v.info;
                }
                if ui.button(tr("Edit")).on_hover_text(tr("Edit the photo (E)")).clicked() {
                    v.start_edit(First::None);
                    ctx.request_repaint();
                }
                let percent = format!("{}{}", (zoom * 100.0).round(), lang::percent());
                let state = if loading { format!("  ·  {}", tr("loading detail…")) } else { String::new() };
                let place = format!("{} / {total}  ·  {percent}{state}", v.index + 1);
                let pair = self.pairs.get(&item.id).map_or(String::new(), |j| format!(" + {}", j.ext.to_uppercase()));
                ui.label(egui::RichText::new(format!("{}{pair}", item.name)).color(TEXT).strong());
                kit::flag_mark(ui, self.ratings.flag(&item.path));
                ui.label(egui::RichText::new(place).color(WEAK));
                ui.add_space(8.0);
                rate = kit::star_buttons(ui, self.stars_of(&item));
                ui.add_space(6.0);
                label = kit::label_buttons(ui, self.label_of(&item));
                if self.unsaved {
                    ui.label(egui::RichText::new(tr("The rating couldn't be saved to disk")).color(ACCENT));
                }
            });
            if let Some(n) = rate {
                self.rate(&[item.clone()], n);
            }
            if let Some(n) = label {
                self.label(&[item.clone()], n);
            }
            if back {
                self.viewer = Some(v);
                self.close_viewer();
                ctx.request_repaint();
                return;
            }
        }
        if let Some(t) = v.rated {
            let left = 1.1 - t.elapsed().as_secs_f32();
            if left > 0.0 {
                let c = pos2(whole.center().x, whole.bottom() - strip_h * was - 70.0);
                paint_rating(ui.painter(), c, self.stars_of(&item), (left * 4.0).min(1.0));
                ctx.request_repaint();
            } else {
                v.rated = None;
            }
        }
        if let Some(t) = v.labelled {
            let left = 1.1 - t.elapsed().as_secs_f32();
            if left > 0.0 {
                let c = pos2(whole.center().x, whole.bottom() - strip_h * was - 70.0);
                paint_label(ui.painter(), c, self.label_of(&item), (left * 4.0).min(1.0));
                ctx.request_repaint();
            } else {
                v.labelled = None;
            }
        }
        if let Some((t, f)) = v.flagged {
            let left = 1.1 - t.elapsed().as_secs_f32();
            if left > 0.0 {
                let c = pos2(whole.center().x, whole.bottom() - strip_h * was - 70.0);
                paint_decision(ui.painter(), c, f, (left * 4.0).min(1.0));
                ctx.request_repaint();
            } else {
                v.flagged = None;
            }
        }
        if v.info {
            self.who.get_or_insert_with(crate::people::who);
            self.info_card(ui, head.left_bottom() + vec2(12.0, 10.0), &item);
        }

        if was > 0.0 {
            let picked = self.film_strip(ui, strip, &mut v, strip_scroll);
            if let Some(i) = picked {
                let shift = v.strip_shift;
                let from = v.index as f32;
                v.go(i, total);
                // After a click the strip smoothly moves to the new photo.
                v.strip_at = from;
                v.strip_shift = shift + from - v.index as f32;
                v.strip_shift = 0.0;
                ctx.request_repaint();
            }
        } else {
            // While the strip is not open we do not prepare thumbnails, the photo has priority.
            self.thumbs.want(near.iter().map(|i| (i.clone(), Tier::Normal)));
            v.strip_at = v.index as f32;
        }

        if v.zoom.is_some() && !over_strip && !idle {
            ctx.set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        if idle && was == 0.0 && !busy {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        self.viewer = Some(v);
    }

    fn film_strip(&mut self, ui: &mut egui::Ui, strip: Rect, v: &mut Viewer, scroll: f32) -> Option<usize> {
        let ctx = ui.ctx().clone();
        let total = self.view.len();
        let h = self.set.strip;
        // Catches clicks so that they do not reach the photo under the strip.
        let resp = ui.interact(strip, Id::unique("strip"), Sense::click_and_drag());
        let p = ui.painter_at(strip);
        p.rect_filled(strip, 0.0, Color32::from_black_alpha(205));

        let cell = (h * 1.36).round();
        let step = cell + 6.0;
        v.strip_shift += (scroll - resp.drag_delta().x) / step;
        let last = total as f32 - 1.0;
        v.strip_shift = v.strip_shift.clamp(-(v.index as f32), last - v.index as f32);
        let goal = v.index as f32 + v.strip_shift;
        // With a large jump there is no point in flying over a thousand photos.
        if (goal - v.strip_at).abs() > 40.0 {
            v.strip_at = goal - 40.0 * (goal - v.strip_at).signum();
        }
        let dt = ctx.input(|i| i.stable_dt).min(0.05);
        v.strip_at += (goal - v.strip_at) * (1.0 - (-dt * 18.0).exp());
        if (goal - v.strip_at).abs() < 0.002 {
            v.strip_at = goal;
        } else {
            ctx.request_repaint();
        }

        let y = strip.top() + STRIP_HEAD;
        // A short strip is centered, a long one cannot be moved past the edge.
        let half = strip.width() * 0.5 / step;
        let mid = if total as f32 * step <= strip.width() {
            last * 0.5
        } else {
            v.strip_at.clamp(half - 0.5, last - half + 0.5)
        };
        let x_of = |i: usize| strip.center().x + (i as f32 - mid) * step;
        let from = (mid - half - 1.0).max(0.0) as usize;
        let to = ((mid + half + 2.0).max(0.0) as usize).min(total);
        let hover = resp.hover_pos().filter(|q| q.y >= y - 6.0);
        let mut picked = None;
        let tier = if h * ui.ctx().pixels_per_point() < 80.0 { Tier::Mini } else { Tier::Normal };
        for i in from..to {
            let r = Rect::from_center_size(pos2(x_of(i), y + h * 0.5), vec2(cell, h));
            let over = hover.is_some_and(|q: Pos2| r.expand2(vec2(3.0, 6.0)).contains(q));
            let here = i == v.index;
            if over && !here {
                p.rect_filled(r.expand(2.0), 3.0, Color32::from_gray(62));
            }
            let item = self.view[i].clone();
            let pic = self.paint_thumb(&p, r, &item, tier);
            if h >= 60.0 {
                let s = (h / 9.0).min(12.0);
                kit::star_tag(&p, pic.left_bottom() + vec2(2.0, -2.0), self.stars_of(&item), s);
            }
            kit::label_strip(&p, pic, self.label_of(&item), 3.0);
            kit::flag_tag(&p, pic, self.ratings.flag(&item.path), (h / 6.0).clamp(8.0, 18.0));
            if here {
                p.rect_stroke(r.expand(2.5), 3.0, Stroke::new(2.0, ACCENT), StrokeKind::Middle);
            }
            if over && resp.clicked() {
                picked = Some(i);
            }
        }
        // Thumbnails around the middle of the strip first, then towards the edges.
        let reach = (to - from) as isize;
        let c = mid.round() as isize;
        let order = (0..=reach).flat_map(|d| [c + d, c - d - 1]);
        let list: Vec<_> = order
            .filter_map(|i| self.view.get(usize::try_from(i).ok()?))
            .map(|i| (i.clone(), tier))
            .collect();
        self.thumbs.want(list.into_iter());

        // Header of the strip: the name under the cursor and the size of the strip.
        let row = Rect::from_min_size(strip.min, vec2(strip.width(), STRIP_HEAD)).shrink2(vec2(14.0, 0.0));
        let named = hover.map(|q| ((q.x - strip.center().x) / step + mid).round().max(0.0) as usize);
        if let Some(i) = self.view.get(named.unwrap_or(v.index)) {
            kit::text_in(&p, row.with_max_x(row.right() - 220.0), Align2::LEFT_CENTER, &i.name, 13.0, TEXT);
        }
        let mut x = row.right();
        for (size, label) in STRIPS.iter().rev() {
            let w = 62.0;
            let r = Rect::from_min_max(pos2(x - w, row.top() + 5.0), pos2(x, row.bottom() - 5.0));
            let b = ui.interact(r, Id::unique(("strip-size", label)), Sense::click());
            let on = self.set.strip == *size;
            if on || b.hovered() {
                p.rect_filled(r, 4.0, Color32::from_gray(if on { 62 } else { 44 }));
            }
            p.text(r.center(), Align2::CENTER_CENTER, tr(label), kit::font(12.0), if on { ACCENT } else { TEXT });
            if b.clicked() {
                self.set.strip = *size;
            }
            x -= w + 4.0;
        }
        picked
    }

    fn info_card(&self, ui: &egui::Ui, at: Pos2, item: &crate::scan::Item) {
        let slot = self.loader.slot(item.id);
        let info = slot.and_then(|s| s.info.as_ref());
        let mut rows: Vec<(&str, String)> = vec![(tr("File"), item.name.clone())];
        rows.push((tr("Size"), kit::bytes(item.size)));
        if let Some(s) = info.and_then(|i| i.seconds) {
            let s = s.round() as u64;
            rows.push((tr("Length"), format!("{}:{:02}", s / 60, s % 60)));
        }
        if item.kind == Kind::Raw {
            rows.push((tr("Format"), format!("RAW ({})", item.ext.to_uppercase())));
        }
        if let Some(i) = info {
            if i.size[0] > 0 {
                let mp = i.size[0] as f64 * i.size[1] as f64 / 1e6;
                rows.push((tr("Dimensions"), lang::decimal(format!("{} × {}  ({mp:.1} Mpx)", i.size[0], i.size[1]))));
            }
            let mut add = |k, v: Option<String>| {
                if let Some(v) = v {
                    rows.push((k, v));
                }
            };
            add(tr("Taken"), i.taken.as_deref().map(kit::exif_date));
            add(tr("Camera"), i.camera.clone());
            add(tr("Lens"), i.lens.clone());
            add(tr("Aperture"), i.aperture.map(|a| lang::decimal(format!("f/{a:.1}"))));
            add(tr("Shutter"), i.exposure.filter(|e| *e > 0.0).map(exposure));
            add("ISO", i.iso.map(|i| format!("{i:.0}")));
            add(tr("Focal length"), i.focal.map(|f| format!("{f:.0} mm")));
            add(tr("Place"), i.place.map(|[a, b]| format!("{a:.4}, {b:.4}")));
        }
        if let Some(w) = self.who.as_ref().and_then(|w| w.get(&item.id)) {
            rows.push((tr("People"), w.join(", ")));
        }
        if let Some(s) = crate::settings::known(item) {
            if !s.words.is_empty() {
                rows.push((tr("Keywords"), s.words.join(", ")));
            }
            if !s.caption.is_empty() {
                rows.push((tr("Description"), s.caption.replace('\n', " ")));
            }
        }
        let hist = slot.and_then(|s| s.hist.as_ref());
        let lines = rows.len() as f32 * 22.0 + 18.0;
        let size = vec2(330.0, lines + if hist.is_some() { 112.0 } else { 0.0 });
        let r = Rect::from_min_size(at, size);
        let p = ui.painter();
        p.rect_filled(r, 7.0, Color32::from_black_alpha(190));
        for (n, (k, v)) in rows.iter().enumerate() {
            let line = Rect::from_min_size(r.min + vec2(14.0, 9.0 + n as f32 * 22.0), vec2(size.x - 28.0, 22.0));
            kit::text_in(p, line, Align2::LEFT_CENTER, k, 12.5, WEAK);
            kit::text_in(p, line.with_min_x(line.left() + 92.0), Align2::LEFT_CENTER, v, 12.5, TEXT);
        }
        if let Some((h, share)) = hist {
            let at = Rect::from_min_size(r.min + vec2(14.0, lines), vec2(size.x - 28.0, 74.0));
            crate::panel::paint_histogram(&ui.painter_at(at), at, Some(h));
            let under = Rect::from_min_size(at.left_bottom() + vec2(0.0, 5.0), vec2(at.width(), 20.0));
            let text = |name: &str, v: f32| format!("{name} {}", crate::panel::percent(v));
            // Half a percent of lost detail is already worth noticing.
            let color = |v: f32| if v > 0.005 { ACCENT } else { WEAK };
            kit::text_in(p, under, Align2::LEFT_CENTER, &text(tr("Pure black"), share[0]), 12.0, color(share[0]));
            kit::text_in(p, under, Align2::RIGHT_CENTER, &text(tr("Overexposed"), share[1]), 12.0, color(share[1]));
        }
    }
}

fn paint_rating(p: &egui::Painter, c: Pos2, n: u8, alpha: f32) {
    let r = Rect::from_center_size(c, vec2(5.0 * 34.0 + 28.0, 52.0));
    p.rect_filled(r, 10.0, Color32::from_black_alpha((180.0 * alpha) as u8));
    for i in 0..5u8 {
        let color = if i < n { ACCENT } else { Color32::from_gray(90) };
        kit::paint_star(p, c + vec2((i as f32 - 2.0) * 34.0, 0.0), 28.0, color.gamma_multiply(alpha));
    }
}

fn paint_label(p: &egui::Painter, c: Pos2, n: u8, alpha: f32) {
    let r = Rect::from_center_size(c, vec2(5.0 * 34.0 + 28.0, 52.0));
    p.rect_filled(r, 10.0, Color32::from_black_alpha((180.0 * alpha) as u8));
    for (i, color) in kit::LABELS.into_iter().enumerate() {
        let on = i + 1 == n as usize;
        let color = if on { color } else { Color32::from_gray(80) };
        p.circle_filled(c + vec2((i as f32 - 2.0) * 34.0, 0.0), if on { 12.0 } else { 6.0 }, color.gamma_multiply(alpha));
    }
}

fn paint_decision(p: &egui::Painter, c: Pos2, f: Flag, alpha: f32) {
    let (text, color) = match f {
        Flag::Kept => (tr("Kept##one"), kit::KEPT),
        Flag::Rejected => (tr("Rejected##one"), kit::REJECTED),
        Flag::None => (tr("Without a mark"), WEAK),
    };
    let g = p.layout_no_wrap(text.to_owned(), kit::font(19.0), color.gamma_multiply(alpha));
    let r = Rect::from_center_size(c, g.size() + vec2(40.0, 20.0));
    p.rect_filled(r, 10.0, Color32::from_black_alpha((190.0 * alpha) as u8));
    p.galley(r.center() - g.size() * 0.5, g, color);
}

pub fn exposure(s: f64) -> String {
    if s >= 0.4 {
        lang::decimal(format!("{s:.1} s"))
    } else {
        format!("1/{:.0} s", 1.0 / s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let mut v = Viewer::new(0);
        let at = vec2(100.0, -40.0);
        let (now, to) = (0.5, 1.0);
        v.zoom_at(to, now, 0.5, at);
        // The photo point under the cursor: (at - pan) / scale is the same before and after.
        assert!(((at - v.pan) / to - at / now).length() < 1e-3);
        v.zoom_at(0.1, 1.0, 0.5, at);
        assert!(v.zoom.is_none() && v.pan == Vec2::ZERO);
    }

    #[test]
    fn preload_order() {
        assert_eq!(neighbours(5, 1, 4, 100), [5, 6, 4, 7, 3]);
        assert_eq!(neighbours(5, -1, 2, 100), [5, 4, 6]);
        assert_eq!(neighbours(0, 1, 4, 3), [0, 1, 2]);
        assert_eq!(neighbours(0, 1, 4, 1), [0]);
    }

    #[test]
    fn fitting() {
        assert_eq!(fit_zoom(vec2(8000.0, 4000.0), vec2(2000.0, 2000.0)), 0.25);
        assert_eq!(fit_zoom(vec2(100.0, 100.0), vec2(2000.0, 2000.0)), 1.0);
        assert_eq!(clamp_pan(vec2(900.0, 5.0), vec2(1200.0, 100.0), vec2(1000.0, 500.0)), vec2(100.0, 0.0));
        assert_eq!(exposure(0.004), "1/250 s");
    }
}
