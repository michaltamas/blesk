//! The area with the photo when editing: zoom, crop, drawing layers, eraser, removal and picker.

use crate::lang::{tr, trf};
use crate::edit::{self, Shape};
use crate::editor::{Editor, Kind, Photo, Tool};
use crate::kit::{self, ACCENT, BG, PANEL, TEXT, WEAK};
use crate::mask::{Area, Local, Part, Stroke as Paint};
use crate::retouch::{self, Spot};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Event, Id, Key, MouseWheelUnit, Painter, Pos2, Rect, Response,
    Sense, Stroke, StrokeKind, TextureHandle, Vec2, pos2, vec2,
};
use std::sync::Arc;
use std::time::Duration;

const MAX_ZOOM: f32 = 8.0;

/// What is being held while dragging.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hold {
    From,
    To,
    Move,
    Side(usize),
    Turn,
    /// A stroke with the brush or the eraser.
    Paint,
    /// A new gradient or circle.
    Draw,
    /// Source of a repaired place.
    Source,
    /// The line between the original and the edited photo.
    Split,
    /// A thing being moved elsewhere.
    Thing,
}

// ---------------------------------------------------------------- layers

/// What the brush does with a place it passes over.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Touch {
    Add,
    Take,
    /// Undoes a manual correction, the original selection of the layer applies again.
    Back,
}

/// What the brush does right now; Alt temporarily swaps adding and erasing.
pub fn touch(t: Tool, alt: bool) -> Touch {
    match (t, alt) {
        (Tool::Brush, false) | (Tool::Eraser, true) => Touch::Add,
        (Tool::Restore, false) => Touch::Back,
        _ => Touch::Take,
    }
}

/// Where in the layer the manual corrections begin: they are the brush-drawn parts at its end.
pub fn by_hand(l: &Local) -> usize {
    let mut from = l.parts.len();
    while from > 1 && matches!(l.parts[from - 1], Part { area: Area::Brush(_), inverted: false, .. }) {
        from -= 1;
    }
    from
}

/// Starts a stroke in a layer and returns the parts being drawn into. Corrections do not stack up,
/// one added and one erased part remain. The sliders of the layer are never touched.
pub fn begin(l: &mut Local, stroke: Paint, touch: Touch) -> Vec<usize> {
    let ink = |p: &mut Part, value: f32| {
        if let Area::Brush(s) = &mut p.area {
            Arc::make_mut(s).push(Paint { value, ..stroke.clone() });
        }
    };
    let add = touch == Touch::Add;
    // A single drawn area can be painted into and erased from directly.
    if let [p] = l.parts.as_mut_slice()
        && matches!(p.area, Area::Brush(_))
        && p.value > 0.0
    {
        if touch == Touch::Back {
            return Vec::new();
        }
        let value = if add ^ p.inverted { 1.0 } else { 0.0 };
        ink(p, value);
        return vec![0];
    }
    let mut first = by_hand(l);
    let mut inked = Vec::new();
    if touch != Touch::Back {
        let Some(i) = (first..l.parts.len()).rev().find(|i| (l.parts[*i].value > 0.0) == add) else {
            let area = Area::Brush(Arc::new(vec![Paint { value: 1.0, ..stroke }]));
            l.parts.push(Part { area, inverted: false, value: if add { 1.0 } else { 0.0 } });
            return vec![l.parts.len() - 1];
        };
        ink(&mut l.parts[i], 1.0);
        inked.push(i);
        first = i + 1;
    }
    // What lies above this part should no longer apply here.
    for i in first..l.parts.len() {
        ink(&mut l.parts[i], 0.0);
        inked.push(i);
    }
    inked
}

/// Swaps where the layer applies and where it does not.
pub fn invert(l: &mut Local) {
    for (i, p) in l.parts.iter_mut().enumerate() {
        if i == 0 {
            p.inverted = !p.inverted;
        } else {
            p.value = 1.0 - p.value;
        }
    }
}

/// Ellipse in pixels of the unturned photo: center, half sizes and direction.
fn ellipse(r: [f32; 4], angle: f32, size: [f32; 2]) -> ([f32; 2], [f32; 2], (f32, f32)) {
    let mid = [(r[0] + r[2]) * 0.5 * size[0], (r[1] + r[3]) * 0.5 * size[1]];
    let half = [(r[2] - r[0]).abs() * 0.5 * size[0], (r[3] - r[1]).abs() * 0.5 * size[1]];
    (mid, half, angle.to_radians().sin_cos())
}

fn boxed(mid: [f32; 2], half: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    let at = |i: usize, k: f32| (mid[i] + half[i].max(size[0] * 0.005) * k) / size[i];
    [at(0, -1.0), at(1, -1.0), at(0, 1.0), at(1, 1.0)]
}

fn drag_area(a: &mut Area, hold: Hold, from: [f32; 2], to: [f32; 2], size: [f32; 2]) {
    let d = [to[0] - from[0], to[1] - from[1]];
    let add = |p: &mut [f32; 2]| *p = [p[0] + d[0], p[1] + d[1]];
    match a {
        Area::Line { zero, full } => match hold {
            Hold::From => add(full),
            Hold::To => add(zero),
            _ => {
                add(full);
                add(zero);
            }
        },
        Area::Round { rect, angle, .. } => {
            let (mid, mut half, (s, c)) = ellipse(*rect, *angle, size);
            let v = [to[0] * size[0] - mid[0], to[1] * size[1] - mid[1]];
            match hold {
                Hold::Side(i) => {
                    let along = if i.is_multiple_of(2) { v[0] * c + v[1] * s } else { v[1] * c - v[0] * s };
                    half[i % 2] = along.abs();
                    *rect = boxed(mid, half, size);
                }
                Hold::Turn => *angle = v[1].atan2(v[0]).to_degrees(),
                _ => *rect = [rect[0] + d[0], rect[1] + d[1], rect[2] + d[0], rect[3] + d[1]],
            }
        }
        _ => {}
    }
}

/// Points of a stroke at regular distances, so that it has no gaps.
fn dabs(from: [f32; 2], to: [f32; 2], radius: f32, size: [f32; 2]) -> Vec<[f32; 2]> {
    let far = ((to[0] - from[0]) * size[0]).hypot((to[1] - from[1]) * size[1]);
    let step = (radius * size[0].max(size[1]) * 0.25).max(1.0);
    let k = step / far.max(1e-6);
    (1..=(far / step) as usize)
        .map(|i| [from[0] + (to[0] - from[0]) * k * i as f32, from[1] + (to[1] - from[1]) * k * i as f32])
        .collect()
}

// ---------------------------------------------------------------- view

/// Conversion between the screen and the unturned photo.
struct View {
    photo: Rect,
    shape: Shape,
    size: [f32; 2],
    file: u16,
    /// Screen points per photo pixel.
    k: f32,
}

impl View {
    fn new(photo: Rect, shape: Shape, p: &Photo) -> Self {
        let (size, file) = (p.plain(), p.facts.orientation);
        let k = photo.width() / shape.size(p.px, file)[0].max(1) as f32;
        Self { photo, shape, size, file, k }
    }

    fn at(&self, q: Pos2) -> [f32; 2] {
        let v = (q - self.photo.min) / self.photo.size();
        self.shape.from_view([v.x, v.y], self.size, self.file)
    }

    fn on(&self, p: [f32; 2]) -> Pos2 {
        let v = self.shape.to_view(p, self.size, self.file);
        self.photo.min + vec2(v[0], v[1]) * self.photo.size()
    }

    /// The same for a place given in pixels.
    fn px(&self, p: [f32; 2]) -> Pos2 {
        self.on([p[0] / self.size[0], p[1] / self.size[1]])
    }

    fn long(&self) -> f32 {
        self.size[0].max(self.size[1])
    }

    /// Radius given as a fraction of the longer side.
    fn radius(&self, r: f32) -> f32 {
        r * self.long() * self.k
    }
}

fn pill(p: &Painter, at: Pos2, a: Align2, text: &str) {
    let g = p.layout_no_wrap(text.to_owned(), kit::font(12.5), TEXT);
    let r = a.anchor_size(at, g.size());
    p.rect_filled(r.expand2(vec2(10.0, 5.0)), 4.0, Color32::from_black_alpha(185));
    p.galley(r.min, g, TEXT);
}

pub fn show(ui: &mut egui::Ui, e: &mut Editor, area: Rect, meanwhile: Option<(egui::TextureId, Vec2)>) {
    let p = ui.painter().with_clip_rect(area);
    p.rect_filled(area, 0.0, BG);
    let resp = ui.interact(area, Id::unique("edit-stage"), Sense::click_and_drag());
    let stage = area.shrink(16.0);
    let (Some(tex), Some(ph)) = (e.after.clone(), e.photo) else {
        if let Some((t, size)) = meanwhile.filter(|_| !e.failed) {
            p.image(t, kit::fit(size, stage), kit::FULL_UV, Color32::WHITE);
        } else {
            let t = if e.failed { tr("This photo couldn't be read.") } else { tr("Preparing the photo…") };
            p.text(stage.center(), Align2::CENTER_CENTER, t, kit::font(14.0), WEAK);
        }
        return;
    };
    let shape = e.shown_shape();
    let full = shape.size(ph.full.map(|n| n as usize), ph.facts.orientation);
    let full = vec2(full[0] as f32, full[1] as f32);
    let ppp = ui.ctx().pixels_per_point();
    let whole = kit::fit(full, stage);
    let fit = whole.width() * ppp / full.x;

    let busy = egui::Popup::is_any_open(ui.ctx());
    let space = ui.input(|i| i.key_down(Key::Space)) && !ui.ctx().egui_wants_keyboard_input();
    let hand = e.tool == Tool::Hand || (space && e.tool != Tool::Crop);
    let jump = std::mem::take(&mut e.jump);
    if e.tool != Tool::Crop && !busy {
        zoom(ui, e, &resp, area, fit, hand, jump);
    }
    // The photo cannot be dragged away from the area.
    let shown = full * e.zoom.unwrap_or(fit) / ppp;
    let room = ((shown - stage.size()) * 0.5).max(Vec2::ZERO);
    e.pan = e.pan.clamp(-room, room);
    let photo = Rect::from_center_size(stage.center() + e.pan, shown);
    draw(e, &p, area, photo, &tex, shape);

    let have = tex.resolution()[0] as f32;
    let seen = photo.intersect(area);
    let more = e.zoom.is_some() && photo.width() * ppp > have * 1.05 && full.x > have * 1.02;
    let seen = more.then(|| {
        let (a, b) = ((seen.min - photo.min) / photo.size(), (seen.max - photo.min) / photo.size());
        [a.x, a.y, b.x, b.y]
    });
    e.look_at(seen, ui.ctx());

    let view = View::new(photo, shape, &ph);
    if hand {
        let split = e.compare && split(ui, e, &resp, photo);
        if e.zoom.is_some() && resp.hovered() && !split {
            ui.set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
    } else {
        match e.tool {
            Tool::Crop => crop_frame(ui, e, &resp, photo),
            Tool::Brush | Tool::Eraser | Tool::Restore => paint(ui, e, &resp, &p, &view),
            Tool::Line | Tool::Round => shapes(ui, e, &resp, &p, &view),
            Tool::Remove => remove(ui, e, &resp, &p, &view),
            Tool::Pick | Tool::White => {
                if let Some(q) = resp.interact_pointer_pos().filter(|q| resp.clicked() && photo.contains(*q)) {
                    e.pick(view.at(q));
                    if e.tool == Tool::White {
                        e.take(Tool::Hand);
                    }
                }
                if resp.hovered() {
                    ui.set_cursor_icon(CursorIcon::Crosshair);
                }
            }
            Tool::Thing => {
                if let Some(q) = resp.interact_pointer_pos().filter(|q| resp.clicked() && !e.seeking && photo.contains(*q)) {
                    if e.clicked().is_some() {
                        e.correct(view.at(q), !ui.input(|i| i.modifiers.alt));
                    } else {
                        e.seek(view.at(q), true);
                    }
                }
                if resp.hovered() {
                    ui.set_cursor_icon(CursorIcon::Crosshair);
                }
            }
            Tool::Hand => {}
        }
    }
    let painting;
    let hint = match e.tool {
        t if t.paints() && let Some(l) = e.layer() => {
            painting = match touch(t, ui.input(|i| i.modifiers.alt)) {
                Touch::Add => trf("Adding to layer {}", &[&l.name]),
                Touch::Take => trf("Erasing from layer {}", &[&l.name]),
                Touch::Back => trf("Restoring the original selection of layer {}", &[&l.name]),
            };
            painting.as_str()
        }
        Tool::Eraser | Tool::Restore => tr("First select a layer on the left"),
        Tool::Brush => tr("Paint on the photo to create a new layer"),
        Tool::Hand if e.show_mask && e.untouched() => tr("The layer applies to the red places. Now move the sliders on the left."),
        Tool::Line if e.layer().is_none() => tr("Drag across the photo: the edit is strongest where you start"),
        Tool::Round if e.layer().is_none() => tr("Drag on the photo from the center of the circle"),
        Tool::Remove if e.carry.is_some() => tr("Drag the thing to its new place"),
        Tool::Remove | Tool::Thing if e.seeking => tr("Looking for the object…"),
        Tool::Thing if e.clicked().is_some() => tr("Click what is missing; with ⌥ click what should not be there"),
        Tool::Thing => tr("Click a person or a thing, a layer only for it is made"),
        Tool::Remove if e.look.spots.is_empty() && e.prefs.object => tr("Click a thing or a person that should disappear"),
        Tool::Remove if e.look.spots.is_empty() => tr("Paint over what should disappear from the photo"),
        Tool::Pick => tr("Click the color you want to change"),
        Tool::White => tr("Click a place that should be gray or white"),
        _ => "",
    };
    if !hint.is_empty() && e.hold.is_none() && e.wet.is_none() {
        pill(&p, area.center_top() + vec2(0.0, 14.0), Align2::CENTER_TOP, hint);
    }
    if let Some(t) = e.waits {
        let left = Duration::from_millis(350).saturating_sub(t.elapsed());
        if left.is_zero() {
            let t = if e.tool == Tool::Remove { tr("Removing…") } else { tr("Working…") };
            pill(&p, area.center_bottom() - vec2(0.0, 14.0), Align2::CENTER_BOTTOM, t);
        } else {
            ui.ctx().request_repaint_after(left);
        }
    }
}

/// Wheel, pinch, double-click and the Z key (`jump`) zoom towards the place under the cursor, two fingers and the hand move.
fn zoom(ui: &egui::Ui, e: &mut Editor, resp: &Response, area: Rect, fit: f32, hand: bool, jump: bool) {
    let now = e.zoom.unwrap_or(fit);
    let mut to = now;
    let center = area.center();
    let mut at = resp.hover_pos().map_or(Vec2::ZERO, |q| q - center);
    if resp.contains_pointer() {
        ui.input(|i| {
            for ev in &i.events {
                let Event::MouseWheel { unit, delta, modifiers, .. } = ev else { continue };
                if modifiers.command {
                    continue;
                }
                if *unit == MouseWheelUnit::Point {
                    if e.zoom.is_some() {
                        e.pan += *delta;
                    }
                } else if delta.y != 0.0 {
                    to *= if delta.y > 0.0 { 1.25 } else { 0.8 };
                }
            }
            to *= i.zoom_delta();
        });
    }
    if hand && resp.double_clicked() {
        to = if e.zoom.is_some() { 0.0 } else { 1.0 };
        at = resp.interact_pointer_pos().map_or(at, |q| q - center);
    } else if jump {
        to = if e.zoom.is_some() { 0.0 } else { 1.0 };
    }
    if to != now {
        let to = to.min(MAX_ZOOM.max(fit));
        if to <= fit * 1.001 {
            e.fit();
        } else {
            e.pan = at - (at - e.pan) * (to / now);
            e.zoom = Some(to);
        }
    }
    let split = matches!(e.hold, Some((Hold::Split, _)));
    if e.zoom.is_some() && !split && ((hand && resp.dragged()) || resp.dragged_by(egui::PointerButton::Middle)) {
        e.pan += resp.drag_delta();
    }
}

fn draw(e: &Editor, p: &Painter, area: Rect, photo: Rect, tex: &TextureHandle, shape: Shape) {
    let detail = e.detail.as_ref().filter(|d| e.zoom.is_some() && d.shape == shape);
    let place = |[l, t, r, b]: [f32; 4]| {
        Rect::from_min_max(photo.min + vec2(l, t) * photo.size(), photo.min + vec2(r, b) * photo.size())
    };
    let layer = |t: &TextureHandle, r: Rect| {
        p.image(t.id(), r, kit::FULL_UV, Color32::WHITE);
    };
    layer(tex, photo);
    if let Some(t) = &e.lost {
        layer(t, photo);
    }
    if let Some(d) = detail {
        layer(&d.after, place(d.part));
        if let Some(t) = &d.lost {
            layer(t, place(d.part));
        }
    }
    let Some(before) = e.before.as_ref().filter(|_| e.compare) else { return };
    let x = photo.left() + photo.width() * e.split;
    let half = p.with_clip_rect(area.with_max_x(x.clamp(area.left(), area.right())));
    half.image(before.id(), photo, kit::FULL_UV, Color32::WHITE);
    if let Some((d, b)) = detail.and_then(|d| Some((d, d.before.as_ref()?))) {
        half.image(b.id(), place(d.part), kit::FULL_UV, Color32::WHITE);
    }
    let seen = photo.intersect(area);
    p.line_segment([pos2(x, seen.top()), pos2(x, seen.bottom())], Stroke::new(1.5, Color32::WHITE));
    p.circle(pos2(x, seen.center().y), 8.0, PANEL, Stroke::new(1.5, Color32::WHITE));
    pill(p, seen.left_top() + vec2(20.0, 14.0), Align2::LEFT_TOP, tr("Before"));
    pill(p, seen.right_top() + vec2(-20.0, 14.0), Align2::RIGHT_TOP, tr("After"));
}

/// Moving the line between the original and the edited photo.
fn split(ui: &egui::Ui, e: &mut Editor, resp: &Response, photo: Rect) -> bool {
    let x = photo.left() + photo.width() * e.split;
    let near = |q: Pos2| e.zoom.is_none() || (q.x - x).abs() < 14.0;
    if resp.drag_started() && ui.input(|i| i.pointer.press_origin()).is_some_and(near) {
        e.hold = Some((Hold::Split, [0.0; 2]));
    }
    let held = matches!(e.hold, Some((Hold::Split, _)));
    if let Some(q) = resp.interact_pointer_pos().filter(|_| held || (resp.clicked() && e.zoom.is_none())) {
        e.split = ((q.x - photo.left()) / photo.width()).clamp(0.0, 1.0);
    }
    if held && !resp.dragged() {
        e.hold = None;
    }
    let over = held || resp.hover_pos().is_some_and(near);
    if over {
        ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    over
}

// ---------------------------------------------------------------- crop

fn crop_frame(ui: &egui::Ui, e: &mut Editor, resp: &Response, photo: Rect) {
    let Some(ph) = e.photo else { return };
    let (size, file) = (ph.plain(), ph.facts.orientation);
    let on = |c: [f32; 4]| {
        Rect::from_min_max(photo.min + vec2(c[0], c[1]) * photo.size(), photo.min + vec2(c[2], c[3]) * photo.size())
    };
    let grip_at = |q: Pos2, r: Rect| {
        let near = |a: f32, b: f32| (a - b).abs() < 16.0;
        let g = [near(q.x, r.left()), near(q.y, r.top()), near(q.x, r.right()), near(q.y, r.bottom())];
        (r.expand(16.0).contains(q)).then_some(g)
    };
    let now = e.look.shape.in_view(size, file);
    if resp.drag_started() {
        let from = ui.input(|i| i.pointer.press_origin());
        e.grip = from.and_then(|q| grip_at(q, on(now)));
    }
    if let Some(g) = e.grip.filter(|_| resp.dragged()) {
        let d = resp.drag_delta() / photo.size();
        e.set_crop(edit::drag_crop(now, g, d.x, d.y, e.crop_ratio()));
    } else {
        e.grip = None;
    }
    let r = on(e.look.shape.in_view(size, file));
    if let Some(g) = e.grip.or_else(|| resp.hover_pos().and_then(|q| grip_at(q, r))) {
        ui.set_cursor_icon(match g {
            [false, false, false, false] => CursorIcon::Grab,
            [true, true, ..] | [_, _, true, true] => CursorIcon::ResizeNwSe,
            [true, _, _, true] | [_, true, true, _] => CursorIcon::ResizeNeSw,
            [true, ..] | [_, _, true, _] => CursorIcon::ResizeHorizontal,
            _ => CursorIcon::ResizeVertical,
        });
    }
    let p = ui.painter();
    let dark = Color32::from_black_alpha(150);
    for part in [
        photo.with_max_y(r.top()),
        photo.with_min_y(r.bottom()),
        Rect::from_min_max(pos2(photo.left(), r.top()), pos2(r.left(), r.bottom())),
        Rect::from_min_max(pos2(r.right(), r.top()), pos2(photo.right(), r.bottom())),
    ] {
        p.rect_filled(part, 0.0, dark);
    }
    let thin = Stroke::new(1.0, Color32::from_white_alpha(90));
    for k in [1.0 / 3.0, 2.0 / 3.0] {
        let (x, y) = (r.left() + r.width() * k, r.top() + r.height() * k);
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], thin);
        p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], thin);
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Middle);
    for c in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] {
        p.circle(c, 5.5, Color32::WHITE, Stroke::new(1.0, Color32::BLACK));
    }
}

// ---------------------------------------------------------------- brush and eraser

struct Mouse {
    at: Option<Pos2>,
    /// The button has just been pressed, is being held.
    pressed: bool,
    down: bool,
    over: bool,
}

fn mouse(ui: &egui::Ui, r: &Response) -> Mouse {
    let down = r.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
    Mouse {
        at: r.interact_pointer_pos().or(r.hover_pos()),
        pressed: down && ui.input(|i| i.pointer.primary_pressed()),
        down,
        over: r.hovered() || down,
    }
}

fn ring(ui: &egui::Ui, p: &Painter, q: Pos2, r: f32, hard: f32, c: Color32) {
    for (k, w) in [(1.0, 1.4), (hard.max(0.05), 0.7)] {
        p.circle_stroke(q, r * k, Stroke::new(w + 1.0, Color32::from_black_alpha(120)));
        p.circle_stroke(q, r * k, Stroke::new(w, c));
    }
    p.circle_filled(q, 1.2, c);
    ui.set_cursor_icon(CursorIcon::None);
}

/// The sign at the cursor says what the brush will do, without looking at the panel.
fn sign(p: &Painter, q: Pos2, r: f32, t: Touch) {
    let o = q + vec2(1.0, 1.0) * (r * 0.71 + 11.0);
    let c = match t {
        Touch::Add => Color32::from_rgb(120, 215, 125),
        Touch::Take => Color32::from_rgb(255, 125, 110),
        Touch::Back => Color32::WHITE,
    };
    p.circle(o, 8.5, Color32::from_black_alpha(190), Stroke::new(1.2, c));
    if t == Touch::Back {
        p.circle_stroke(o, 3.2, Stroke::new(1.8, c));
        return;
    }
    p.line_segment([o - vec2(4.2, 0.0), o + vec2(4.2, 0.0)], Stroke::new(2.0, c));
    if t == Touch::Add {
        p.line_segment([o - vec2(0.0, 4.2), o + vec2(0.0, 4.2)], Stroke::new(2.0, c));
    }
}

fn paint(ui: &egui::Ui, e: &mut Editor, resp: &Response, p: &Painter, v: &View) {
    let m = mouse(ui, resp);
    let how = touch(e.tool, ui.input(|i| i.modifiers.alt));
    let b = e.prefs.brush;
    let Some(q) = m.at else {
        e.hold = None;
        return;
    };
    let here = v.at(q);
    if m.pressed {
        if e.layer().is_none() && how == Touch::Add {
            e.add_layer(Kind::Brush.start(), tr("Brush"));
        }
        if let Some(l) = e.layer_mut() {
            let first = Paint { value: 1.0, flow: b.flow, dabs: vec![[here[0], here[1], b.size, b.hard]] };
            e.inks = begin(l, first, how);
            e.hold = Some((Hold::Paint, here));
            e.reveal();
        }
    } else if let Some((Hold::Paint, from)) = e.hold.filter(|_| m.down) {
        let new = dabs(from, here, b.size, v.size);
        let inks = std::mem::take(&mut e.inks);
        if let Some(last) = new.last().copied()
            && let Some(l) = e.layer_mut()
        {
            for i in &inks {
                if let Some(Part { area: Area::Brush(s), .. }) = l.parts.get_mut(*i)
                    && let Some(s) = Arc::make_mut(s).last_mut()
                {
                    s.dabs.extend(new.iter().map(|p| [p[0], p[1], b.size, b.hard]));
                }
            }
            e.hold = Some((Hold::Paint, last));
        }
        e.inks = inks;
    } else if !m.down {
        e.hold = None;
    }
    if m.over {
        ring(ui, p, q, v.radius(b.size), b.hard, Color32::WHITE);
        sign(p, q, v.radius(b.size), how);
    }
}

// ---------------------------------------------------------------- gradient and circle

fn shapes(ui: &egui::Ui, e: &mut Editor, resp: &Response, p: &Painter, v: &View) {
    let m = mouse(ui, resp);
    let (tool, which) = (e.tool, e.part_of);
    let now = e.layer().and_then(|l| l.parts.get(which)).map(|p| p.area.clone()).filter(|a| Kind::of(a).tool() == tool);
    let grips: Vec<(Hold, Pos2)> = match &now {
        Some(Area::Line { zero, full }) => {
            let mid = [(zero[0] + full[0]) * 0.5, (zero[1] + full[1]) * 0.5];
            vec![(Hold::From, v.on(*full)), (Hold::To, v.on(*zero)), (Hold::Move, v.on(mid))]
        }
        Some(Area::Round { rect, angle, .. }) => {
            let (mid, half, (s, c)) = ellipse(*rect, *angle, v.size);
            let along = |x: f32, y: f32| v.px([mid[0] + x * c - y * s, mid[1] + x * s + y * c]);
            vec![
                (Hold::Move, v.px(mid)),
                (Hold::Side(0), along(half[0], 0.0)),
                (Hold::Side(1), along(0.0, half[1])),
                (Hold::Side(2), along(-half[0], 0.0)),
                (Hold::Side(3), along(0.0, -half[1])),
                (Hold::Turn, along(half[0] + 26.0 / v.k, 0.0)),
            ]
        }
        _ => Vec::new(),
    };
    let within = |here: [f32; 2]| match &now {
        Some(Area::Round { rect, angle, .. }) => {
            let (mid, half, (s, c)) = ellipse(*rect, *angle, v.size);
            let d = [here[0] * v.size[0] - mid[0], here[1] * v.size[1] - mid[1]];
            ((d[0] * c + d[1] * s) / half[0]).hypot((d[1] * c - d[0] * s) / half[1]) < 0.9
        }
        _ => false,
    };
    let mut new = None;
    if let Some(q) = m.at {
        let here = v.at(q);
        let under = grips.iter().map(|g| (g.0, g.1.distance(q))).min_by(|a, b| a.1.total_cmp(&b.1)).filter(|g| g.1 < 15.0);
        let under = under.map(|u| u.0).or(within(here).then_some(Hold::Move));
        if m.pressed {
            e.hold = Some((under.unwrap_or(Hold::Draw), here));
        } else if let Some((h, from)) = e.hold.filter(|_| m.down) {
            let far = ((here[0] - from[0]) * v.size[0]).hypot((here[1] - from[1]) * v.size[1]);
            match (&now, h) {
                (_, Hold::Draw) if far * v.k > 4.0 => {
                    new = Some(if tool == Tool::Line {
                        Area::Line { full: from, zero: here }
                    } else {
                        let feather = if let Some(Area::Round { feather, .. }) = &now { *feather } else { 0.5 };
                        let mid = [from[0] * v.size[0], from[1] * v.size[1]];
                        Area::Round { rect: boxed(mid, [far, far], v.size), angle: 0.0, feather }
                    });
                }
                (Some(a), h) if h != Hold::Draw && far > 0.0 => {
                    let mut a = a.clone();
                    drag_area(&mut a, h, from, here, v.size);
                    e.hold = Some((h, here));
                    new = Some(a);
                }
                _ => {}
            }
        } else if !m.down {
            e.hold = None;
        }
        if m.over {
            ui.set_cursor_icon(if under.is_some() { CursorIcon::Grab } else { CursorIcon::Crosshair });
        }
    } else {
        e.hold = None;
    }
    let line = |a: Pos2, b: Pos2, w: f32| {
        p.line_segment([a, b], Stroke::new(w + 1.5, Color32::from_black_alpha(110)));
        p.line_segment([a, b], Stroke::new(w, Color32::WHITE));
    };
    match new.as_ref().or(now.as_ref()) {
        Some(Area::Line { zero, full }) => {
            let (a, b) = (v.on(*full), v.on(*zero));
            let side = (b - a).rot90().normalized() * 3000.0;
            for (k, w) in [(0.0, 1.4), (0.5, 0.7), (1.0, 1.4)] {
                let c = a + (b - a) * k;
                line(c - side, c + side, w);
            }
        }
        Some(Area::Round { rect, angle, .. }) => {
            let (mid, half, (s, c)) = ellipse(*rect, *angle, v.size);
            let edge: Vec<Pos2> = (0..=64)
                .map(|i| {
                    let (y, x) = (i as f32 / 32.0 * std::f32::consts::PI).sin_cos();
                    let (x, y) = (x * half[0], y * half[1]);
                    v.px([mid[0] + x * c - y * s, mid[1] + x * s + y * c])
                })
                .collect();
            edge.windows(2).for_each(|w| line(w[0], w[1], 1.2));
        }
        _ => {}
    }
    if new.is_none() {
        for (h, q) in &grips {
            let fill = if *h == Hold::Turn { ACCENT } else { Color32::WHITE };
            p.circle(*q, 5.0, fill, Stroke::new(1.0, Color32::BLACK));
        }
    }
    let Some(a) = new else { return };
    if now.is_some() {
        if let Some(x) = e.layer_mut().and_then(|l| l.parts.get_mut(which)) {
            x.area = a;
        }
    } else {
        let hold = e.hold;
        let kind = Kind::of(&a);
        e.add_layer(a, kind.name());
        e.hold = hold;
    }
}

// ---------------------------------------------------------------- removal

/// Lightens the painted place; overlapping dabs merge into one area.
fn blot(p: &Painter, v: &View, dabs: &[[f32; 4]], c: Color32) {
    let k = if dabs.len() < 4 { 0.35 } else { 0.075 };
    for d in dabs {
        p.circle_filled(v.on([d[0], d[1]]), v.radius(d[2]), c.gamma_multiply(k));
    }
}

fn remove(ui: &egui::Ui, e: &mut Editor, resp: &Response, p: &Painter, v: &View) {
    const RED: Color32 = Color32::from_rgb(255, 84, 60);
    let m = mouse(ui, resp);
    if let Some(keep) = e.carry {
        let Some(s) = e.spot.and_then(|i| e.look.spots.get(i)) else {
            e.carry = None;
            return;
        };
        let here = m.at.map(|q| v.at(q));
        if m.pressed && let Some(h) = here {
            e.hold = Some((Hold::Thing, h));
        }
        let by = match (e.hold, here) {
            (Some((Hold::Thing, from)), Some(h)) => [h[0] - from[0], h[1] - from[1]],
            _ => [0.0; 2],
        };
        for s in s.strokes.iter() {
            blot(p, v, &s.dabs, RED);
            let there: Vec<_> = s.dabs.iter().map(|d| [d[0] + by[0], d[1] + by[1], d[2], d[3]]).collect();
            blot(p, v, &there, ACCENT);
        }
        ui.set_cursor_icon(if m.down { CursorIcon::Grabbing } else { CursorIcon::Grab });
        if !m.down && let Some((Hold::Thing, _)) = e.hold.take() && by[0].abs() + by[1].abs() > 0.003 {
            e.carry = None;
            e.relocate(by, keep);
        }
        return;
    }
    let place = |s: &Spot| s.strokes.iter().flat_map(|s| s.dabs.first()).next().map(|d| [d[0], d[1]]);
    let marks: Vec<Option<[f32; 2]>> = e.look.spots.iter().map(place).collect();
    // The place the replacement is taken from can be dragged only for a repair with one source.
    let source = e.spot.and_then(|i| {
        let s = e.look.spots.get(i).filter(|s| matches!(s.kind, retouch::Kind::Heal | retouch::Kind::Clone))?;
        let at = marks[i]?;
        Some((i, [at[0] + s.shift[0], at[1] + s.shift[1]]))
    });
    let mut over = None;
    if let Some(q) = m.at {
        let here = v.at(q);
        let on_source = source.is_some_and(|(_, s)| v.on(s).distance(q) < 12.0);
        over = marks.iter().position(|a| a.is_some_and(|a| v.on(a).distance(q) < 10.0)).filter(|_| e.wet.is_none());
        let r = e.prefs.fix;
        if m.pressed {
            if on_source {
                e.hold = Some((Hold::Source, here));
            } else if over.is_some() {
                e.spot = over;
            } else if e.prefs.object {
                e.spot = None;
                if !e.seeking {
                    e.seek(here, false);
                }
            } else {
                e.spot = None;
                e.wet = Some(Paint { value: 1.0, flow: 1.0, dabs: vec![[here[0], here[1], r, 1.0]] });
            }
        } else if m.down {
            if let (Some((Hold::Source, from)), Some((i, _))) = (e.hold, source) {
                let s = &mut Arc::make_mut(&mut e.look.spots)[i];
                s.shift = [s.shift[0] + here[0] - from[0], s.shift[1] + here[1] - from[1]];
                e.hold = Some((Hold::Source, here));
            }
            if let Some(w) = &mut e.wet
                && let Some(l) = w.dabs.last().copied()
            {
                w.dabs.extend(dabs([l[0], l[1]], here, r, v.size).iter().map(|p| [p[0], p[1], r, 1.0]));
            }
        }
        if on_source || over.is_some() {
            ui.set_cursor_icon(CursorIcon::PointingHand);
        } else if m.over && e.prefs.object {
            ui.set_cursor_icon(CursorIcon::Crosshair);
        } else if m.over {
            ring(ui, p, q, v.radius(r), 1.0, Color32::WHITE);
        }
    }
    if !m.down {
        e.hold = None;
        if let Some(mut w) = e.wet.take() {
            // The stroke is written to the file to this many places; the same replacement is then found after opening.
            w.dabs.iter_mut().flatten().for_each(|x| *x = (*x * 1e6).round() / 1e6);
            Arc::make_mut(&mut e.look.spots).push(Spot::best(w));
        }
    }
    if let Some(w) = &e.wet {
        blot(p, v, &w.dabs, RED);
        return;
    }
    let shown = over.or(e.spot).and_then(|i| e.look.spots.get(i));
    if let Some(s) = shown {
        s.strokes.iter().for_each(|s| blot(p, v, &s.dabs, ACCENT));
    }
    if let Some((i, s)) = source
        && let Some(a) = marks[i]
    {
        let (a, b) = (v.on(a), v.on(s));
        p.line_segment([b, a], Stroke::new(1.5, Color32::WHITE));
        p.circle(b, 7.0, Color32::from_black_alpha(90), Stroke::new(1.5, Color32::WHITE));
    }
    for (i, a) in marks.iter().enumerate() {
        let Some(a) = a else { continue };
        let c = if e.spot == Some(i) { ACCENT } else { Color32::WHITE };
        p.circle(v.on(*a), 5.0, Color32::from_black_alpha(110), Stroke::new(1.5, c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::Weight;

    const SIZE: [f32; 2] = [600.0, 400.0];

    #[test]
    fn dragging_shapes() {
        let mut a = Area::Line { zero: [0.5, 0.6], full: [0.5, 0.3] };
        drag_area(&mut a, Hold::Move, [0.5, 0.5], [0.6, 0.4], SIZE);
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-4;
        let Area::Line { zero, full } = a else { panic!() };
        assert!(near(zero, [0.6, 0.5]) && near(full, [0.6, 0.2]));
        let mut a = Area::Round { rect: [0.4, 0.4, 0.6, 0.6], angle: 0.0, feather: 0.5 };
        drag_area(&mut a, Hold::Side(0), [0.6, 0.5], [0.8, 0.5], SIZE);
        drag_area(&mut a, Hold::Turn, [0.8, 0.5], [0.5, 0.9], SIZE);
        let Area::Round { rect, angle, .. } = a else { panic!() };
        assert!((rect[2] - 0.8).abs() < 1e-4 && (rect[0] - 0.2).abs() < 1e-4 && (rect[3] - 0.6).abs() < 1e-4);
        assert!((angle - 90.0).abs() < 1e-3);
    }

    #[test]
    fn place_on_screen_and_back() {
        for file in 1..=8 {
            let s = Shape { crop: [0.2, 0.3, 0.7, 0.8], angle: 9.0, orientation: 5, ..Shape::default() };
            let v = s.to_view([0.44, 0.51], SIZE, file);
            let q = s.from_view(v, SIZE, file);
            assert!((q[0] - 0.44).abs() + (q[1] - 0.51).abs() < 1e-4);
        }
    }

    fn dab(x: f32) -> Paint {
        Paint { value: 1.0, flow: 1.0, dabs: vec![[x, 0.5, 0.05, 1.0]] }
    }

    fn force(l: &Local, x: f32, light: f32) -> f32 {
        Weight::new(l, SIZE).at(x, 0.5, light)
    }

    fn light_layer() -> Local {
        Local::new("v".into(), Area::Light([0.5, 0.6, 1.0, 1.0]))
    }

    /// Adding and erasing work on every layer, its settings stay.
    #[test]
    fn brush_works_on_every_layer() {
        let everywhere = [
            Area::Line { zero: [0.5, 1.5], full: [0.5, 1.0] },
            Area::Round { rect: [-1.0, -1.0, 2.0, 2.0], angle: 0.0, feather: 0.1 },
            Area::Light([0.5, 0.6, 1.0, 1.0]),
        ];
        let at = |l: &Local, x: f32| force(l, x, 0.9);
        for area in everywhere {
            let mut l = Local::new("v".into(), area);
            l.look.exposure = 1.3;
            assert!(at(&l, 0.3) > 0.99);
            assert!(begin(&mut l, dab(0.3), Touch::Back).is_empty(), "without corrections there is nothing to restore");
            begin(&mut l, dab(0.3), Touch::Take);
            begin(&mut l, dab(0.6), Touch::Take);
            assert!(at(&l, 0.3) < 0.01 && at(&l, 0.6) < 0.01 && at(&l, 0.45) > 0.99);
            for _ in 0..4 {
                begin(&mut l, dab(0.3), Touch::Add);
                assert!(at(&l, 0.3) > 0.99 && at(&l, 0.6) < 0.01);
                begin(&mut l, dab(0.3), Touch::Take);
                assert!(at(&l, 0.3) < 0.01);
            }
            assert_eq!((l.parts.len(), by_hand(&l)), (3, 1), "alternating does not add parts");
            assert_eq!(l.look.exposure, 1.3);
        }
        for inverted in [false, true] {
            let mut l = Local::new("v".into(), Kind::Brush.start());
            l.parts[0].inverted = inverted;
            begin(&mut l, dab(0.3), Touch::Add);
            assert!(at(&l, 0.3) > 0.99);
            begin(&mut l, dab(0.3), Touch::Take);
            assert!(at(&l, 0.3) < 0.01 && l.parts.len() == 1);
        }
    }

    /// After restoring, brightness decides again; adding selects a dark place too.
    #[test]
    fn going_back_to_the_first_choice() {
        for last in [Touch::Add, Touch::Take] {
            let mut l = light_layer();
            for t in [Touch::Take, Touch::Add, last] {
                begin(&mut l, dab(0.3), t);
            }
            assert_eq!(force(&l, 0.3, 0.1) > 0.99, last == Touch::Add);
            assert_eq!(begin(&mut l, dab(0.3), Touch::Back), [1, 2]);
            assert!(force(&l, 0.3, 0.9) > 0.99 && force(&l, 0.3, 0.1) < 0.01);
        }
        // A layer from the previous version, where corrections alternated.
        let mut l = light_layer();
        for value in [0.0, 1.0, 0.0, 1.0] {
            l.parts.push(Part { area: Area::Brush(Arc::new(vec![dab(0.3)])), inverted: false, value });
        }
        assert_eq!(begin(&mut l, dab(0.3), Touch::Take), [3, 4]);
        assert!(force(&l, 0.3, 0.9) < 0.01 && l.parts.len() == 5);
    }

    #[test]
    fn inverting_everything() {
        let mut l = light_layer();
        begin(&mut l, dab(0.3), Touch::Take);
        begin(&mut l, dab(0.6), Touch::Add);
        let was = l.clone();
        invert(&mut l);
        for (x, light) in [(0.3, 0.9), (0.3, 0.1), (0.6, 0.1), (0.9, 0.9), (0.9, 0.1), (0.9, 0.55)] {
            assert!((force(&l, x, light) + force(&was, x, light) - 1.0).abs() < 1e-4);
        }
        invert(&mut l);
        assert!(l == was);
    }

    #[test]
    fn strokes_have_no_gaps() {
        let d = dabs([0.1, 0.5], [0.9, 0.5], 0.02, SIZE);
        assert!(d.len() > 100 && d.windows(2).all(|w| (w[1][0] - w[0][0]) * SIZE[0] < 0.02 * SIZE[0] * 0.26));
        assert!(dabs([0.1, 0.5], [0.1005, 0.5], 0.02, SIZE).is_empty());
    }
}
