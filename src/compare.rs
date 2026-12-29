//! Several photos side by side with a common zoom. Rejected ones leave the screen and the next ones take
//! their place, until the best is left.

use crate::actions::{Act, Outcome};
use crate::app::App;
use crate::decode;
use crate::kit::{self, ACCENT, Icon, TEXT, WEAK, icon_button};
use crate::lang::{self, tr};
use crate::rating::Flag;
use crate::scan::Item;
use crate::settings;
use crate::similar;
use crate::thumbs::Tier;
use eframe::egui::{self, Align2, Color32, CursorIcon, Id, Key, Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Most photos on screen at once.
const MOST: usize = 4;
/// Sharpness is estimated for at most this many photos.
const MEASURED: usize = 24;
const HEAD: f32 = 40.0;
const FOOT: f32 = 30.0;
const MAX_ZOOM: f32 = 8.0;

pub struct Compare {
    pub items: Vec<Arc<Item>>,
    /// Rejected while comparing.
    out: HashSet<u64>,
    pub focus: usize,
    /// The first photo on screen.
    first: usize,
    /// Display pixels per photo pixel, `None` is the whole photo; and the point of the photo in the middle.
    pub zoom: Option<f32>,
    pub center: Vec2,
    pub seen: HashMap<u64, similar::Seen>,
    from_viewer: bool,
    /// All show the same scene, so their sharpness can be compared.
    alike: bool,
}

impl Compare {
    fn new(items: Vec<Arc<Item>>, focus: usize, from_viewer: bool) -> Self {
        let center = Vec2::splat(0.5);
        Self { items, out: HashSet::new(), focus, first: 0, zoom: None, center, seen: HashMap::new(), from_viewer, alike: false }
    }

    /// Photos still in the game.
    pub fn left(&self) -> Vec<Arc<Item>> {
        self.items.iter().filter(|i| !self.out.contains(&i.id)).cloned().collect()
    }

    /// Keeps the selected photo among those on screen.
    fn settle(&mut self, total: usize) {
        self.focus = self.focus.min(total.saturating_sub(1));
        let most = MOST.min(total);
        self.first = self.first.clamp((self.focus + 1).saturating_sub(most), self.focus).min(total - most);
    }
}

/// Splits the area so that the photos are as large as possible.
fn split(area: Rect, n: usize, aspect: f32) -> Vec<Rect> {
    let size = |cols: usize| {
        let rows = n.div_ceil(cols);
        let cell = vec2(area.width() / cols as f32, area.height() / rows as f32);
        (cell.x / aspect).min(cell.y - FOOT)
    };
    let cols = (1..=n).max_by(|a, b| size(*a).total_cmp(&size(*b))).unwrap_or(1);
    let rows = n.div_ceil(cols);
    let cell = vec2(area.width() / cols as f32, area.height() / rows as f32);
    (0..n)
        .map(|i| Rect::from_min_size(area.min + vec2((i % cols) as f32 * cell.x, (i / cols) as f32 * cell.y), cell).shrink(3.0))
        .collect()
}

impl App {
    /// Compares the chosen photos, otherwise the group of similar shots, otherwise the photo and the next one.
    pub fn start_compare(&mut self, ctx: &egui::Context, item: &Arc<Item>) {
        let from_viewer = self.viewer.is_some();
        let mut items = if from_viewer { Vec::new() } else { self.targets(item) };
        if items.len() < 2 {
            items = match self.groups.get(&item.id) {
                Some(p) => {
                    let mut g: Vec<_> = self
                        .view
                        .iter()
                        .filter_map(|i| self.groups.get(&i.id).filter(|q| q.group == p.group).map(|q| (q.at, i.clone())))
                        .collect();
                    g.sort_by_key(|x| x.0);
                    g.into_iter().map(|x| x.1).collect()
                }
                None => Vec::new(),
            };
        }
        if items.len() < 2 {
            let at = self.view.iter().position(|i| i.id == item.id).unwrap_or(0);
            let from = at.min(self.view.len().saturating_sub(2));
            items = self.view[from..].iter().take(2).cloned().collect();
        }
        if items.len() < 2 {
            self.say(tr("There is nothing to compare with"));
            return;
        }
        let focus = items.iter().position(|i| i.id == item.id).unwrap_or(0);
        let some: Vec<_> = items.iter().take(MEASURED).cloned().collect();
        if !from_viewer {
            self.fullscreen = Some(true);
        }
        let group = |i: &Arc<Item>| self.groups.get(&i.id).map(|p| p.group);
        let alike = group(&items[0]).is_some() && items.iter().all(|i| group(i) == group(&items[0]));
        self.compare = Some(Compare { alike, ..Compare::new(items, focus, from_viewer) });
        for i in some.into_iter().filter(|i| alike && !i.remote) {
            self.measure.push(i);
        }
        self.measure_next(ctx);
    }

    /// Estimates sharpness one photo after another, so that it does not hold back what is on screen.
    fn measure_next(&mut self, ctx: &egui::Context) {
        if self.compare.is_none() {
            self.measure.clear();
        }
        if self.measuring || self.measure.is_empty() {
            return;
        }
        self.measuring = true;
        let i = self.measure.remove(0);
        self.in_background(ctx, move || {
            let made = std::panic::catch_unwind(|| decode::system(&i, 3000, None, &|| true));
            Outcome::Measured(i.id, made.ok().flatten().map(|d| similar::see(&d.px)).unwrap_or_default())
        });
    }

    pub fn measured(&mut self, id: u64, seen: similar::Seen) {
        self.measuring = false;
        if let Some(c) = &mut self.compare {
            c.seen.insert(id, seen);
        }
    }

    fn end_compare(&mut self, c: &Compare, at: Option<&Arc<Item>>) {
        self.compare = None;
        self.measure.clear();
        self.loader.together = 1;
        self.loader.rest();
        if !c.from_viewer {
            self.fullscreen = Some(false);
        }
        let p = at.map(|i| i.path.clone());
        self.jump_to(p.as_deref());
    }

    pub fn show_compare(&mut self, ui: &mut egui::Ui, target: u32) {
        let ctx = ui.ctx().clone();
        self.measure_next(&ctx);
        let Some(mut c) = self.compare.take() else { return };
        // Undo returns the photo to the screen too.
        c.out.retain(|id| c.items.iter().any(|i| i.id == *id && self.ratings.flag(&i.path) == Flag::Rejected));
        let left = c.left();
        if left.is_empty() {
            self.end_compare(&c, c.items.first().cloned().as_ref());
            return;
        }
        c.settle(left.len());
        let whole = ui.max_rect();
        ui.painter().rect_filled(whole, 0.0, Color32::from_gray(12));
        let notch = if self.shot.is_none() || self.try_full { crate::mac::notch_height() } else { 0.0 };
        let top = whole.with_min_y(whole.top() + notch);
        let head = Rect::from_min_size(top.min, vec2(top.width(), HEAD));
        let area = top.with_min_y(head.bottom());
        let shown: Vec<Arc<Item>> = left[c.first..].iter().take(MOST).cloned().collect();
        let busy = self.asking() || egui::Popup::is_any_open(&ctx);
        let item = left[c.focus].clone();
        let mut act = if busy { None } else { self.photo_keys(&ctx) };
        let mut close = false;

        // ---------------------------------------------------- keys
        let ppp = ctx.pixels_per_point();
        let mut wanted = None;
        if !busy {
            ctx.input(|i| {
                let n = |k| i.num_presses(k) as isize;
                let by = n(Key::ArrowRight) + n(Key::ArrowDown) + n(Key::Space) - n(Key::ArrowLeft) - n(Key::ArrowUp);
                c.focus = c.focus.saturating_add_signed(by).min(left.len() - 1);
                if i.key_pressed(Key::Z) && !i.modifiers.command {
                    wanted = Some(if c.zoom.is_some() { None } else { Some(1.0) });
                }
                close = i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter);
            });
            if let Some(n) = kit::star_key(&ctx) {
                self.rate(std::slice::from_ref(&item), n);
            }
        }

        // ---------------------------------------------------- header
        let mut keep = false;
        let mut kid = ui.new_child(UiBuilder::new().max_rect(head.shrink2(vec2(8.0, 7.0))));
        kid.horizontal(|ui| {
            close |= icon_button(ui, Icon::Back, tr("Back (Esc)"), false, true).clicked();
            ui.label(egui::RichText::new(tr("Comparison")).color(TEXT).strong());
            let place = if left.len() > shown.len() {
                format!("{}–{} / {}", c.first + 1, c.first + shown.len(), left.len())
            } else {
                lang::count(left.len(), "photo|photos")
            };
            ui.label(egui::RichText::new(place).color(WEAK));
            ui.add_space(8.0);
            keep = ui
                .add_enabled(left.len() > 1, egui::Button::new(tr("Keep this one, reject the rest")))
                .on_hover_text(tr("⌘Z takes it back"))
                .clicked();
            ui.add_space(8.0);
            ui.label(egui::RichText::new(tr("X rejects, P keeps, Z zooms in, ← → chooses")).size(12.0).color(WEAK));
        });

        // ---------------------------------------------------- photos
        let sizes: Vec<Vec2> = shown.iter().map(|i| self.size_of(i)).collect();
        let aspect = sizes.iter().map(|s| s.x / s.y).sum::<f32>() / sizes.len() as f32;
        let cells = split(area, shown.len(), aspect);
        let resp = ui.interact(area, Id::unique("compare"), Sense::click_and_drag());
        let pictures: Vec<Rect> = cells.iter().map(|r| r.with_max_y(r.bottom() - FOOT)).collect();
        let fit = |k: usize| (pictures[k].width() * ppp / sizes[k].x).min(pictures[k].height() * ppp / sizes[k].y).min(1.0);
        let under = |q: Pos2| pictures.iter().position(|r| r.contains(q));
        // Where in the photo the cursor is.
        let point = |c: &Compare, k: usize, q: Pos2| {
            let z = c.zoom.unwrap_or(fit(k));
            let mid = if c.zoom.is_some() { c.center } else { Vec2::splat(0.5) };
            mid + (q - pictures[k].center()) * ppp / (sizes[k] * z)
        };
        if (resp.drag_started() || resp.clicked())
            && let Some(k) = resp.interact_pointer_pos().and_then(|q| cells.iter().position(|r| r.contains(q)))
        {
            c.focus = c.first + k;
        }
        let hover = resp.hover_pos();
        let pinch = ctx.input(|i| i.zoom_delta());
        let wheel = ctx.input(|i| i.events.iter().fold(Vec2::ZERO, |s, e| match e {
            egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, .. } if !modifiers.command => s + *delta,
            _ => s,
        }));
        let notches = ctx.input(|i| i.events.iter().fold(0.0, |s, e| match e {
            egui::Event::MouseWheel { unit, delta, modifiers, .. } if !modifiers.command && *unit != egui::MouseWheelUnit::Point => s + delta.y,
            _ => s,
        }));
        if let Some((k, q)) = hover.and_then(|q| Some((under(q)?, q))).filter(|_| !busy) {
            let by = pinch * 1.25f32.powf(notches);
            let now = c.zoom.unwrap_or(fit(k));
            let to = if resp.double_clicked() || wanted.take().is_some() { Some(if c.zoom.is_some() { 0.0 } else { 1.0 }) } else { (by != 1.0).then_some(now * by) };
            if let Some(to) = to {
                let at = point(&c, k, q);
                let to = to.min(MAX_ZOOM);
                c.zoom = (to > fit(k) * 1.001).then_some(to);
                // The place under the cursor stays under it.
                c.center = at - (q - pictures[k].center()) * ppp / (sizes[k] * to.max(1e-3));
                ctx.request_repaint();
            }
        }
        if let Some(z) = wanted {
            c.zoom = z;
            c.center = Vec2::splat(0.5);
        }
        if let Some(z) = c.zoom {
            let k = hover.and_then(under).unwrap_or(0);
            c.center -= (resp.drag_delta() + wheel) * ppp / (sizes[k] * z);
            // The photo cannot be moved past its edge.
            let half = pictures[k].size() * ppp / (sizes[k] * z) * 0.5;
            let hold = |v: f32, h: f32| if h >= 0.5 { 0.5 } else { v.clamp(h, 1.0 - h) };
            c.center = vec2(hold(c.center.x, half.x), hold(c.center.y, half.y));
            if hover.is_some() {
                ctx.set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            }
        }

        let seen: Vec<_> = left.iter().filter_map(|i| Some((i.id, c.seen.get(&i.id)?))).collect();
        let all_measured = c.alike && seen.len() == left.len();
        let best = similar::best(&seen).filter(|_| all_measured);
        // Rejected shots still help to tell whose eyes are closed.
        let whole: Vec<_> = c.seen.iter().map(|(id, s)| (*id, s)).collect();
        let shut = if c.alike { similar::closed(&whole) } else { HashSet::new() };
        let mut full = false;
        for (k, i) in shown.iter().enumerate() {
            let on = c.first + k == c.focus;
            let z = c.zoom.unwrap_or(fit(k));
            let mid = if c.zoom.is_some() { c.center } else { Vec2::splat(0.5) };
            let size = sizes[k] * z / ppp;
            let photo = Rect::from_min_size(pictures[k].center() - mid * size, size);
            let p = ui.painter_at(pictures[k]);
            let slot = self.loader.slot(i.id);
            let preview = slot.and_then(|s| s.preview.as_ref()).map(|t| (t.id(), t.resolution_vec2()));
            full |= c.zoom.is_some() && preview.is_none_or(|t| sizes[k].max_elem() * z > t.1.max_elem() * 1.05);
            match preview.or(self.thumbs.best(i.id, Tier::Large)) {
                Some((tex, _)) => {
                    p.image(tex, photo, kit::FULL_UV, Color32::WHITE);
                }
                None if slot.is_some_and(|s| s.failed) => kit::paint_broken(&p, pictures[k]),
                None => {}
            }
            for t in slot.filter(|_| c.zoom.is_some()).map(|s| &s.tiles[..]).unwrap_or_default() {
                let r = Rect::from_min_max(photo.min + t.part.min.to_vec2() * size, photo.min + t.part.max.to_vec2() * size);
                if r.intersects(pictures[k]) {
                    p.image(t.tex.id(), r, t.uv, Color32::WHITE);
                }
            }
            let p = ui.painter();
            let foot = cells[k].with_min_y(pictures[k].bottom());
            if on {
                p.rect_stroke(cells[k].expand(1.5), 3.0, Stroke::new(2.0, ACCENT), StrokeKind::Middle);
            }
            let row = foot.shrink2(vec2(8.0, 0.0));
            let mut x = row.left() + kit::text_in(p, row.with_max_x(row.left() + row.width() * 0.5), Align2::LEFT_CENTER, &i.name, 13.0, if on { TEXT } else { WEAK }) + 10.0;
            if let Some(color) = kit::label_color(self.label_of(i)) {
                p.circle_filled(pos2(x + 5.0, row.center().y), 5.5, color);
                x += 18.0;
            }
            let stars = self.stars_of(i);
            kit::paint_stars(p, pos2(x, row.center().y), stars, 14.0);
            x += stars as f32 * 14.0 + 8.0;
            if let Some((_, faces)) = best.filter(|b| b.0 == i.id) {
                let t = if faces { tr("Probably the best") } else { tr("Probably the sharpest") };
                kit::text_in(p, row.with_min_x(x), Align2::LEFT_CENTER, t, 12.0, kit::KEPT);
            } else if shut.contains(&i.id) {
                kit::text_in(p, row.with_min_x(x), Align2::LEFT_CENTER, tr("Eyes probably closed"), 12.0, kit::REJECTED);
            }
            kit::flag_tag(p, pictures[k], self.ratings.flag(&i.path), 22.0);
            if let Some(n) = slot.and_then(|s| s.info.as_ref()) {
                let mut t = Vec::new();
                t.extend(n.exposure.filter(|e| *e > 0.0).map(crate::viewer::exposure));
                t.extend(n.aperture.map(|a| lang::decimal(format!("f/{a:.1}"))));
                t.extend(n.iso.map(|i| format!("ISO {i:.0}")));
                kit::text_in(p, row.with_min_x(row.left() + row.width() * 0.6), Align2::RIGHT_CENTER, &t.join("  "), 12.0, WEAK);
            }
        }

        // ---------------------------------------------------- loading
        self.loader.together = shown.len();
        let mut near = vec![left[c.focus].clone()];
        near.extend(shown.iter().filter(|i| i.id != near[0].id).cloned().collect::<Vec<_>>());
        // The one that comes after a rejected photo.
        near.extend(left.get(c.first + shown.len()).cloned());
        if let Some(t) = self.loader.want(&near, target, full, true) {
            ctx.request_repaint_after(t);
        }
        self.thumbs.want(near.iter().map(|i| (i.clone(), Tier::Large)));

        if keep {
            let rest: Vec<_> = left.iter().filter(|i| i.id != item.id).cloned().collect();
            c.out.extend(rest.iter().map(|i| i.id));
            self.decide(&item, &rest);
            c.focus = 0;
            ctx.request_repaint();
        }
        if close || matches!(act, Some(Act::Compare)) {
            let at = left.get(c.focus).cloned();
            self.end_compare(&c, at.as_ref());
            ctx.request_repaint();
            return;
        }
        match act.take() {
            Some(Act::Flag(f)) => {
                self.flag(std::slice::from_ref(&item), f);
                if f == Flag::Rejected {
                    c.out.insert(item.id);
                    if left.len() == 2 {
                        self.say(tr("The best one is left, ⌘Z returns the others"));
                    }
                }
                ctx.request_repaint();
            }
            Some(Act::Label(n)) => self.label(std::slice::from_ref(&item), n),
            Some(Act::Undo) => {
                self.undo(&ctx);
                ctx.request_repaint();
            }
            _ => {}
        }
        if self.compare.is_none() {
            self.compare = Some(c);
        }
    }

    /// Dimensions of the photo; until they are known, the shape of what is at hand is enough.
    fn size_of(&mut self, i: &Item) -> Vec2 {
        let slot = self.loader.slot(i.id);
        if let Some(s) = slot.map(|s| s.size).filter(|s| s[0] > 0) {
            return vec2(s[0] as f32, s[1] as f32);
        }
        match self.thumbs.best(i.id, Tier::Large) {
            Some((_, t)) => t * (6000.0 / t.max_elem()),
            None => vec2(6000.0, 4000.0),
        }
    }
}

// ---------------------------------------------------------------- marks on the open photo

/// What can be marked on the photo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Marked {
    /// Sharp edges.
    Focus,
    /// Overexposure and pure black.
    Lost,
}

/// Computes the picture that is laid over the photo.
pub fn mark_picture(i: &Item, what: Marked) -> Option<crate::mac::Pixels> {
    let d = decode::system(i, 2600, None, &|| true).or_else(|| decode::quick(i, 2600, None, &|| true))?;
    let (px, turn) = (d.px.size, d.turn);
    let set = settings::of(i);
    let d = settings::dress(i, &set, d);
    match what {
        Marked::Lost => crate::edit::warning(&d.px, [true; 2]),
        Marked::Focus => {
            let mut p = edges(&d.px);
            if turn > 0 {
                let size = crate::edit::plain_size(px, turn).map(|n| n as f32);
                let on = |at| set.look.shape.to_view(at, size, turn);
                for [x, y, w, h] in decode::focus(i) {
                    let (a, b) = (on([x - w / 2.0, y - h / 2.0]), on([x + w / 2.0, y + h / 2.0]));
                    frame(&mut p, on([x, y]), [(a[0] - b[0]).abs(), (a[1] - b[1]).abs()]);
                }
            }
            Some(p)
        }
    }
}

/// A white frame around the place the camera focused on, a square when its size is not known.
fn frame(p: &mut crate::mac::Pixels, at: [f32; 2], size: [f32; 2]) {
    let [w, h] = p.size;
    let long = w.max(h) as f32;
    let (x, y) = (at[0] * w as f32, at[1] * h as f32);
    let line = (long * 0.0012).max(1.5);
    let half = if size[0] > 0.0 && size[1] > 0.0 { [size[0] * w as f32 / 2.0, size[1] * h as f32 / 2.0] } else { [long * 0.022; 2] };
    let span = |c: f32, half: f32, n: usize| {
        let reach = half + line * 2.0;
        ((c - reach).clamp(0.0, n as f32) as usize, (c + reach + 1.0).clamp(0.0, n as f32) as usize)
    };
    let ((x0, x1), (y0, y1)) = (span(x, half[0], w), span(y, half[1], h));
    for py in y0..y1 {
        for px in x0..x1 {
            let far = ((px as f32 + 0.5 - x).abs() - half[0]).max((py as f32 + 0.5 - y).abs() - half[1]);
            // A dark edge keeps it visible on a bright photo.
            match far.abs() {
                d if d <= line * 0.6 => p.px[py * w + px] = Color32::WHITE,
                d if d <= line * 1.4 => p.px[py * w + px] = Color32::BLACK,
                _ => {}
            }
        }
    }
}

/// Places with the finest contrast. The limit follows the photo, so that something shows even in fog.
fn edges(px: &crate::mac::Pixels) -> crate::mac::Pixels {
    let [w, h] = px.size;
    let y: Vec<f32> = px.px.iter().map(|c| c.r() as f32 * 0.21 + c.g() as f32 * 0.72 + c.b() as f32 * 0.07).collect();
    let mut out = vec![Color32::TRANSPARENT; w * h];
    let mut force = vec![0.0f32; w * h];
    for r in 1..h.saturating_sub(1) {
        for i in r * w + 1..(r + 1) * w - 1 {
            force[i] = (4.0 * y[i] - y[i - 1] - y[i + 1] - y[i - w] - y[i + w]).abs();
        }
    }
    let mut some: Vec<f32> = force.iter().step_by((w * h / 100_000).max(1) | 1).copied().collect();
    let at = some.len() * 97 / 100;
    if some.is_empty() {
        return crate::mac::Pixels { size: px.size, px: out };
    }
    let limit = some.select_nth_unstable_by(at, f32::total_cmp).1.max(18.0);
    for (o, f) in out.iter_mut().zip(&force) {
        if *f >= limit {
            *o = Color32::from_rgb(255, 60, 40);
        }
    }
    crate::mac::Pixels { size: px.size, px: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photos_fill_the_screen() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0));
        let place = |n, a| {
            let v = split(area, n, a);
            (v.iter().filter(|r| r.top() < 10.0).count(), v.len())
        };
        assert_eq!((place(2, 1.5), place(2, 0.66), place(4, 1.5), place(4, 0.66)), ((2, 2), (2, 2), (2, 4), (4, 4)));
        assert!(split(area, 3, 1.5).iter().all(|r| area.contains_rect(*r)));
    }

    #[test]
    fn frame_stays_in_the_photo() {
        let blank = || crate::mac::Pixels { size: [600, 400], px: vec![Color32::TRANSPARENT; 600 * 400] };
        let mut p = blank();
        frame(&mut p, [0.5, 0.25], [0.0; 2]);
        assert_eq!(p.px[100 * 600 + 300], Color32::TRANSPARENT);
        assert_eq!(p.px[100 * 600 + 313], Color32::WHITE);
        for at in [[0.0, 0.0], [1.0, 1.0], [-3.0, 9.0], [0.999, 0.0]] {
            frame(&mut blank(), at, [0.0; 2]);
            frame(&mut blank(), at, [3.0, 0.1]);
        }
    }

    #[test]
    fn edges_mark_only_sharp_places() {
        let (w, h) = (300, 100);
        let px = (0..w * h).map(|i| {
            let x = i % w;
            Color32::from_gray(if x < 100 { if x / 5 % 2 == 0 { 20 } else { 230 } } else { (x / 3) as u8 + 40 })
        });
        let e = edges(&crate::mac::Pixels { size: [w, h], px: px.collect() });
        let marked = |from: usize, to: usize| e.px.iter().enumerate().filter(|(i, c)| (from..to).contains(&(i % w)) && c.a() > 0).count();
        assert!(marked(0, 100) > 1000);
        assert_eq!(marked(105, 300), 0);
    }
}
