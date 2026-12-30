//! Editing panel: top bar with tools, histogram, layers, sliders, color editor and photo strip.

use crate::lang::{self, mark, tr, trf};
use crate::app::App;
use crate::color::{self, Swatch};
use crate::detail::Fine;
use crate::edit::{self, Extra, Look, Spline, WHOLE};
use crate::editor::{Editor, Hist, Kind, Press, RATIOS, Tab, Tool, Zone};
use crate::film::{self, Bad, Film};
use crate::kit::{self, ACCENT, BG, HOVER, Icon, LINE, PANEL, RAISED, TEXT, WEAK, icon_button};
use crate::mask::{Area, Local, Part};
use crate::model;
use crate::presets;
use crate::settings::Version;
use crate::retouch;
use crate::stage;
use crate::thumbs::Tier;
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Id, Layout, Mesh, Painter, Pos2, Rect, Response, ScrollArea,
    Sense, Shape as Form, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use std::sync::Arc;

// ---------------------------------------------------------------- slider

/// Colors under the slider: from, to.
type Colors<'a> = Option<&'a [Color32]>;

const HUES: [Color32; 7] = [
    Color32::from_rgb(70, 200, 200),
    Color32::from_rgb(80, 110, 230),
    Color32::from_rgb(200, 80, 210),
    Color32::from_rgb(225, 80, 75),
    Color32::from_rgb(215, 200, 70),
    Color32::from_rgb(85, 195, 90),
    Color32::from_rgb(70, 200, 200),
];
const RAINBOW: [Color32; 7] = [
    Color32::from_rgb(225, 80, 75),
    Color32::from_rgb(215, 200, 70),
    Color32::from_rgb(85, 195, 90),
    Color32::from_rgb(70, 200, 200),
    Color32::from_rgb(80, 110, 230),
    Color32::from_rgb(200, 80, 210),
    Color32::from_rgb(225, 80, 75),
];
const WARMTH: [Color32; 2] = [Color32::from_rgb(70, 130, 235), Color32::from_rgb(240, 160, 60)];
const TINTS: [Color32; 2] = [Color32::from_rgb(85, 190, 90), Color32::from_rgb(205, 85, 205)];

const ROW: f32 = 23.0;
const NAME: f32 = 104.0;
const NUMBER: f32 = 48.0;

/// The number at a slider the way a person sees and types it.
struct Number {
    now: f64,
    range: [f64; 2],
    digits: usize,
    /// Show a plus with a positive number.
    sign: bool,
    unit: &'static str,
}

impl Number {
    fn text(&self, v: f64) -> String {
        let n = if v == 0.0 { 0.0 } else { v };
        let s = if self.sign && n > 0.0 { format!("+{n:.*}", self.digits) } else { format!("{n:.*}", self.digits) };
        lang::decimal(s).replace('-', "−") + self.unit
    }

    fn parse(s: &str) -> Option<f64> {
        let s = s.replace(',', ".").replace('−', "-");
        s.trim_matches(|c: char| !c.is_ascii_digit() && c != '-' && c != '.').parse().ok()
    }
}

enum Moved {
    /// Position of the handle 0 to 1.
    To(f32),
    Typed(f64),
}

fn gradient(p: &Painter, r: Rect, cs: &[Color32]) {
    let mut m = Mesh::default();
    for (i, c) in cs.iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / (cs.len() - 1) as f32;
        m.colored_vertex(pos2(x, r.top()), *c);
        m.colored_vertex(pos2(x, r.bottom()), *c);
        if i > 0 {
            let n = i as u32 * 2;
            m.add_triangle(n - 2, n - 1, n);
            m.add_triangle(n - 1, n, n + 1);
        }
    }
    p.add(m);
}

/// Row: name, track and a number that can be typed over. `zero` is the resting position.
fn bar(ui: &mut Ui, name: &str, k: f32, zero: f32, number: Number, colors: Colors) -> Option<Moved> {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let track = Rect::from_min_max(pos2(r.left() + NAME, r.center().y - 1.5), pos2(r.right() - NUMBER - 10.0, r.center().y + 1.5));
    let zone = Rect::from_min_max(pos2(r.left(), r.top()), pos2(track.right() + 6.0, r.bottom()));
    let resp = ui.interact(zone, ui.scope_id().with(("bar", name)), Sense::click_and_drag());
    let mut out = None;
    if resp.double_clicked() {
        out = Some(Moved::To(zero));
    } else if (resp.dragged() || resp.clicked())
        && let Some(q) = resp.interact_pointer_pos().filter(|q| resp.dragged() || q.x > track.left() - 8.0)
    {
        let k = ((q.x - track.left()) / track.width()).clamp(0.0, 1.0);
        // Near the resting position it snaps.
        out = Some(Moved::To(if (k - zero).abs() < 0.012 { zero } else { k }));
    }
    let on = ui.is_enabled();
    let resp = resp.on_hover_text_at_pointer(tr("Double-click restores the default"));
    let still = (k - zero).abs() < 1e-4;
    let k = if let Some(Moved::To(k)) = out { k } else { k };

    let mut v = number.now;
    let box_ = Rect::from_min_max(pos2(r.right() - NUMBER, r.top() + 2.0), r.right_bottom() - vec2(0.0, 2.0));
    let mut kid = ui.new_child(UiBuilder::new().id_salt(name).max_rect(box_));
    let s = kid.style_mut();
    s.override_font_id = Some(kit::font(11.5));
    s.spacing.button_padding = vec2(2.0, 0.0);
    s.spacing.interact_size = box_.size();
    s.visuals.override_text_color = Some(if still { WEAK } else { TEXT });
    s.visuals.widgets.inactive.weak_bg_fill = BG;
    s.visuals.widgets.hovered.weak_bg_fill = LINE;
    let edit = egui::DragValue::new(&mut v)
        .range(number.range[0]..=number.range[1])
        .speed((number.range[1] - number.range[0]) / 400.0)
        .update_while_editing(false)
        .custom_formatter(|v, _| number.text(v))
        .custom_parser(Number::parse);
    if kid.add_sized(box_.size(), edit).changed() && v != number.now {
        out = Some(Moved::Typed(v));
    }

    let p = ui.painter();
    kit::text_in(p, r.with_max_x(track.left() - 8.0), Align2::LEFT_CENTER, name, 12.0, if on { TEXT } else { WEAK });
    let at = |k: f32| track.left() + track.width() * k;
    if let Some(cs) = colors {
        gradient(p, track, cs);
    } else {
        p.rect_filled(track, 1.5, Color32::from_gray(20));
        p.rect_filled(Rect::from_two_pos(pos2(at(zero), track.top()), pos2(at(k), track.bottom())), 1.5, ACCENT);
    }
    let size = if resp.hovered() || resp.dragged() { 6.0 } else { 5.0 };
    p.circle(pos2(at(k), track.center().y), size, Color32::from_gray(if on { 205 } else { 110 }), Stroke::new(1.0, LINE));
    out
}

/// Slider of the value `v` from `min` to `max` resting at `rest`.
fn slide_at(ui: &mut Ui, name: &str, v: &mut f32, [min, max]: [f32; 2], rest: f32, unit: &str, colors: Colors) {
    let (scale, digits, sign, unit) = match unit {
        "EV" => (1.0, 2, true, ""),
        "°" => (1.0, 1, true, "°"),
        "1" => (1.0, 0, false, ""),
        "%" => (100.0, 0, false, lang::percent()),
        " px" => (1.0, 1, false, " px"),
        _ => (100.0, 0, true, ""),
    };
    // Lightroom stores whole numbers, exposure in hundredths.
    let step = if digits > 0 { 100.0 } else { scale };
    let round = |v: f32| (v * step).round() / step;
    let to = |v: f32| ((v - min) / (max - min)).clamp(0.0, 1.0);
    let number = Number { now: (*v * scale) as f64, range: [(min * scale) as f64, (max * scale) as f64], digits, sign, unit };
    match bar(ui, name, to(*v), to(rest), number, colors) {
        Some(Moved::To(k)) => *v = if k == to(rest) { rest } else { round(min + (max - min) * k) },
        Some(Moved::Typed(x)) => *v = round(x as f32 / scale).clamp(min, max),
        None => {}
    }
}

fn slide(ui: &mut Ui, name: &str, v: &mut f32, range: [f32; 2], unit: &str, colors: Colors) {
    slide_at(ui, name, v, range, 0.0, unit, colors);
}

const ONE: [f32; 2] = [-1.0, 1.0];

fn slider(ui: &mut Ui, name: &str, v: &mut f32) {
    slide(ui, name, v, ONE, "", None);
}

/// Temperature in kelvins and tint for a RAW; `shot` is what the photo was taken with.
fn kelvin(ui: &mut Ui, white: &mut Option<[f32; 2]>, shot: [f32; 2]) {
    let [k, t] = white.unwrap_or(shot);
    // A scale on which every step is equally large for the eye.
    let to = |k: f32| (1.0 - (1e6 / k - 20.0) / 480.0).clamp(0.0, 1.0);
    let zero = to(shot[0]);
    let number = Number { now: k as f64, range: [2000.0, 50_000.0], digits: 0, sign: false, unit: " K" };
    match bar(ui, tr("Temperature"), to(k), zero, number, Some(&WARMTH)) {
        Some(Moved::To(x)) if x == zero => *white = Some([shot[0], t]),
        Some(Moved::To(x)) => *white = Some([(1e6 / (20.0 + (1.0 - x) * 480.0) / 50.0).round() * 50.0, t]),
        Some(Moved::Typed(v)) => *white = Some([v.round() as f32, t]),
        None => {}
    }
    let to = |t: f32| (t / 300.0 + 0.5).clamp(0.0, 1.0);
    let zero = to(shot[1]);
    let number = Number { now: t as f64, range: [-150.0, 150.0], digits: 0, sign: true, unit: "" };
    let k = white.unwrap_or(shot)[0];
    match bar(ui, tr("Tint"), to(t), zero, number, Some(&TINTS)) {
        Some(Moved::To(x)) if x == zero => *white = Some([k, shot[1]]),
        Some(Moved::To(x)) => *white = Some([k, ((x - 0.5) * 300.0).round()]),
        Some(Moved::Typed(v)) => *white = Some([k, v.round() as f32]),
        None => {}
    }
    if *white == Some(shot) {
        *white = None;
    }
}

// ---------------------------------------------------------------- building blocks

/// Foldable part of the panel. Returns `true` when it should be reset.
fn section(ui: &mut Ui, name: &str, dirty: bool, body: impl FnOnce(&mut Ui)) -> bool {
    let id = Id::unique(("edit-section", name));
    let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(true);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
    let button = Rect::from_center_size(pos2(r.right() - 15.0, r.center().y), vec2(24.0, 22.0));
    let reset = dirty && ui.interact(button, id.with("reset"), Sense::click()).on_hover_text(tr("Reset this section")).clicked();
    if resp.clicked() && !reset {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let full = r.expand2(vec2(10.0, 0.0));
    let p = ui.painter();
    p.rect_filled(full, 0.0, if resp.hovered() { RAISED } else { HOVER });
    p.line_segment([full.left_top(), full.right_top()], Stroke::new(1.0, LINE));
    let icon = Rect::from_center_size(pos2(r.left() + 5.0, r.center().y), Vec2::ZERO);
    kit::paint_icon(p, icon, if open { Icon::Down } else { Icon::Forward }, WEAK);
    p.text(pos2(r.left() + 18.0, r.center().y), Align2::LEFT_CENTER, name, kit::font(12.5), TEXT);
    if dirty {
        let over = ui.rect_contains_pointer(button);
        kit::paint_icon(p, button, Icon::Reset, if over { ACCENT } else { WEAK });
    }
    if open {
        ui.add_space(4.0);
        // Equal slider names in different parts must not get mixed up.
        ui.push_id(name, body);
        ui.add_space(7.0);
    }
    reset
}

fn note(ui: &mut Ui, s: &str) {
    ui.add(egui::Label::new(egui::RichText::new(s).size(12.0).color(WEAK)).wrap());
}

/// A row of equally wide switches.
fn choice(ui: &mut Ui, names: &[&str], now: usize) -> Option<usize> {
    let mut out = None;
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let w = r.width() / names.len() as f32;
    ui.painter().rect_filled(r, 3.0, BG);
    for (i, name) in names.iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()));
        let resp = ui.interact(b, ui.scope_id().with(("choice", *name)), Sense::click());
        if i == now || resp.hovered() {
            ui.painter().rect_filled(b.shrink(2.0), 2.0, if i == now { RAISED } else { PANEL });
        }
        ui.painter().text(b.center(), Align2::CENTER_CENTER, name, kit::font(12.0), if i == now { ACCENT } else { TEXT });
        if resp.clicked() {
            out = Some(i);
        }
    }
    ui.add_space(4.0);
    out
}

fn rgb(c: [f32; 3]) -> Color32 {
    let b = c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    Color32::from_rgb(b[0], b[1], b[2])
}

/// Color wheel: hue is the direction (right 0°, counterclockwise), saturation the distance from the center.
fn disc(p: &Painter, o: Pos2, r: f32, at: impl Fn(f32) -> Color32) {
    const N: u32 = 72;
    let mut m = Mesh::default();
    m.colored_vertex(o, Color32::from_gray(96));
    for i in 0..N {
        let a = i as f32 / N as f32;
        m.colored_vertex(spot(o, r, a * 360.0), at(a));
        m.add_triangle(0, i + 1, (i + 1) % N + 1);
    }
    p.add(m);
    p.circle_stroke(o, r, Stroke::new(1.5, LINE));
}

fn spot(o: Pos2, r: f32, degrees: f32) -> Pos2 {
    let (s, c) = degrees.to_radians().sin_cos();
    o + vec2(c, -s) * r
}

fn knob(p: &Painter, at: Pos2, c: Color32) {
    p.circle(at, 5.0, c, Stroke::new(1.5, Color32::WHITE));
    p.circle_stroke(at, 6.5, Stroke::new(1.0, Color32::from_black_alpha(140)));
}

// ---------------------------------------------------------------- top bar

pub fn top(ui: &mut Ui, e: &mut Editor, r: Rect, left: f32, stars: u8, can_paste: bool) -> Option<Press> {
    let mut press = None;
    ui.painter().rect_filled(r, 0.0, PANEL);
    ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, LINE));
    let _ = ui.interact(r, Id::unique("edit-top"), Sense::click_and_drag());
    let row = r.shrink2(vec2(10.0, 7.0));
    let mut kid = ui.new_child(UiBuilder::new().id_salt("top-left").max_rect(row.with_max_x(r.left() + left)).layout(Layout::left_to_right(Align::Center)));
    kid.spacing_mut().item_spacing.x = 3.0;
    let done = egui::Button::new(egui::RichText::new(tr("Done")).color(Color32::BLACK)).fill(ACCENT);
    if kid.add(done).on_hover_text(tr("Edits are saved with the photo the same way Lightroom does it (Esc)")).clicked() {
        press = Some(Press::Done);
    }
    if kid.button(tr("Cancel")).on_hover_text(tr("Close without saving changes")).clicked() {
        press = Some(Press::Cancel);
    }
    kid.add_space(12.0);
    let (undo, redo) = (e.can_undo(), e.can_redo());
    if icon_button(&mut kid, Icon::Undo, tr("Undo (⌘Z)"), false, undo).clicked() {
        e.undo();
    }
    if icon_button(&mut kid, Icon::Redo, tr("Redo (⇧⌘Z)"), false, redo).clicked() {
        e.redo();
    }
    let changed = e.look != Look::default();
    if icon_button(&mut kid, Icon::Reset, tr("Reset all edits"), false, changed).clicked() && changed {
        e.reset();
    }

    let mut kid = ui.new_child(UiBuilder::new().id_salt("top-right").max_rect(row.with_min_x(r.left() + left + 260.0)).layout(Layout::right_to_left(Align::Center)));
    kid.spacing_mut().item_spacing.x = 3.0;
    let ready = e.photo.is_some();
    if icon_button(&mut kid, Icon::Export, tr("Export a finished copy (⇧⌘E)"), false, ready).clicked() && ready {
        press = Some(Press::Export);
    }
    if icon_button(&mut kid, Icon::Paste, tr("Paste copied edits (⇧⌘V)"), false, can_paste).clicked() {
        press = Some(Press::Paste);
    }
    if icon_button(&mut kid, Icon::Copy, tr("Copy edits to another photo (⇧⌘C)"), false, changed).clicked() {
        press = Some(Press::Copy);
    }
    kid.add_space(8.0);
    let layer = e.layer().is_some();
    if icon_button(&mut kid, Icon::Mask, tr("Show in red where the layer applies (M)"), e.show_mask, layer).clicked() {
        e.flip_mask();
    }
    let cropping = e.tool == Tool::Crop;
    if icon_button(&mut kid, Icon::Compare, tr("Compare with the original photo (Y)"), e.compare, !cropping).clicked() && !cropping {
        e.compare = !e.compare;
    }
    let zoom = e.zoom.map_or(tr("Fit").to_owned(), |z| format!("{:.0}{}", z * 100.0, lang::percent()));
    let b = egui::Button::new(egui::RichText::new(zoom).size(12.0)).min_size(vec2(52.0, 24.0));
    if kid.add_enabled(!cropping, b).on_hover_text(tr("Actual size or whole photo (Z)")).clicked() {
        e.pan = Vec2::ZERO;
        e.zoom = if e.zoom.is_some() { None } else { Some(1.0) };
    }
    if r.width() > 960.0 {
        kid.add_space(8.0);
        if let Some(n) = kit::star_buttons(&mut kid, stars) {
            press = Some(Press::Rate(n));
        }
        kid.add_space(6.0);
        let room = kid.available_rect_before_wrap();
        if room.width() > 60.0 {
            kit::text_in(ui.painter(), room, Align2::RIGHT_CENTER, &e.item.name, 12.0, WEAK);
        }
    }

    let mut kid = ui.new_child(UiBuilder::new().id_salt("top-tools").max_rect(row.with_min_x(r.left() + left + 6.0)).layout(Layout::left_to_right(Align::Center)));
    kid.spacing_mut().item_spacing.x = 1.0;
    for (t, icon, tip) in [
        (Tool::Hand, Icon::Hand, tr("Move around; double-click zooms in (H, or hold the space bar)")),
        (Tool::Crop, Icon::Crop, tr("Crop (C)")),
        (Tool::Brush, Icon::Brush, tr("Brush: adds to the layer (B)")),
        (Tool::Eraser, Icon::Eraser, tr("Eraser: takes away from the layer, its settings stay (X)")),
        (Tool::Line, Icon::Line, tr("Gradient (L)")),
        (Tool::Round, Icon::Round, tr("Radial gradient (T)")),
        (Tool::Remove, Icon::Remove, tr("Remove something from the photo (Q)")),
        (Tool::Pick, Icon::Pipette, tr("Pick a color from the photo (P)")),
    ] {
        if icon_button(&mut kid, icon, tip, e.tool == t, ready).clicked() && ready {
            e.take(t);
        }
    }
    press
}

// ---------------------------------------------------------------- left panel

pub fn tools(ui: &mut Ui, e: &mut Editor, r: Rect) -> Option<Press> {
    ui.painter().rect_filled(r, 0.0, PANEL);
    ui.painter().line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, LINE));
    let _ = ui.interact(r, Id::unique("edit-side"), Sense::click_and_drag());
    let mut kid = ui.new_child(UiBuilder::new().id_salt("edit-panel").max_rect(r.shrink2(vec2(12.0, 8.0))));
    let ui = &mut kid;
    histogram(ui, e.hist.as_deref());
    warnings(ui, e);
    tabs(ui, e);
    let ready = e.photo.is_some();
    let tab = e.prefs.tab;
    e.peek = None;
    ScrollArea::vertical().id_salt(("edit", tab as u8)).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_width(ui.available_width() - 6.0);
        ui.spacing_mut().item_spacing = vec2(6.0, 1.0);
        ui.add_enabled_ui(ready, |ui| match tab {
            Tab::Shape => shape_tab(ui, e),
            Tab::Fix => fix_tab(ui, e),
            Tab::Looks => looks_tab(ui, e),
            _ => layered(ui, e, tab),
        });
        ui.add_space(12.0);
    });
    None
}

fn histogram(ui: &mut Ui, h: Option<&Hist>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), Sense::hover());
    paint_histogram(&ui.painter_at(r), r, h);
}

pub fn paint_histogram(p: &Painter, r: Rect, h: Option<&Hist>) {
    p.rect_filled(r, 2.0, Color32::from_gray(22));
    for k in 1..4 {
        let x = r.left() + r.width() * k as f32 / 4.0;
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, Color32::from_gray(33)));
    }
    let Some(h) = h else { return };
    // The colors add up, so the common part is gray.
    for (c, h) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)].iter().zip(&h[1..]) {
        hill(p, r.shrink2(vec2(0.0, 3.0)), h, Color32::from_rgba_premultiplied(c.0 * 150, c.1 * 140, c.2 * 165, 0));
    }
}

pub fn percent(v: f32) -> String {
    let v = v * 100.0;
    let s = match v {
        0.0 => "0".to_owned(),
        v if v < 0.1 => "< 0.1".to_owned(),
        v if v < 10.0 => format!("{v:.1}"),
        v => format!("{v:.0}"),
    };
    lang::decimal(s) + lang::percent()
}

/// Under the histogram: how much of the photo is pure black and overexposed; a click marks those places.
fn warnings(ui: &mut Ui, e: &mut Editor) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let all = [
        (tr("Pure black"), tr("Mark pure black without any detail in blue (J toggles both)")),
        (tr("Overexposed"), tr("Mark overexposed places in red (J toggles both)")),
    ];
    let half = r.width() * 0.5;
    for (i, (name, tip)) in all.into_iter().enumerate() {
        let b = Rect::from_min_size(r.min + vec2(half * i as f32, 0.0), vec2(half, r.height())).shrink2(vec2(2.0, 0.0));
        let resp = ui.interact(b, Id::unique(("edit-warn", i)), Sense::click()).on_hover_text(tip);
        let on = e.prefs.warn[i];
        let p = ui.painter();
        if on || resp.hovered() {
            p.rect_filled(b, 3.0, if on { RAISED } else { HOVER });
        }
        let dot = Rect::from_center_size(pos2(b.left() + 12.0, b.center().y), vec2(10.0, 10.0));
        let fill = if on { edit::LOST[i] } else { Color32::TRANSPARENT };
        p.rect(dot, 2.0, fill, Stroke::new(1.5, edit::LOST[i]), StrokeKind::Inside);
        let c = if on || e.share[i] > 0.0 { TEXT } else { WEAK };
        p.text(pos2(b.left() + 23.0, b.center().y), Align2::LEFT_CENTER, name, kit::font(12.0), c);
        p.text(pos2(b.right() - 7.0, b.center().y), Align2::RIGHT_CENTER, percent(e.share[i]), kit::font(12.0), c);
        if resp.clicked() {
            e.prefs.warn[i] = !on;
        }
    }
}

fn hill(p: &Painter, r: Rect, h: &[f32; 128], c: Color32) {
    let mut m = Mesh::default();
    for (i, v) in h.iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / 127.0;
        m.colored_vertex(pos2(x, r.bottom() - r.height() * v), c);
        m.colored_vertex(pos2(x, r.bottom()), c);
        if i > 0 {
            let n = i as u32 * 2;
            m.add_triangle(n - 2, n - 1, n);
            m.add_triangle(n - 1, n, n + 1);
        }
    }
    p.add(m);
}

fn tabs(ui: &mut Ui, e: &mut Editor) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let all = [
        (Tab::Light, Icon::Light, tr("Light")),
        (Tab::Color, Icon::Color, tr("Color")),
        (Tab::Detail, Icon::Detail, tr("Detail")),
        (Tab::Shape, Icon::Crop, tr("Geometry")),
        (Tab::Fix, Icon::Remove, tr("Retouch")),
        (Tab::Looks, Icon::List, tr("Looks##tab")),
    ];
    let w = r.width() / all.len() as f32;
    for (i, (t, icon, name)) in all.into_iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()));
        let resp = ui.interact(b, Id::unique(("edit-tab", name)), Sense::click());
        let on = e.prefs.tab == t;
        let c = if on { ACCENT } else if resp.hovered() { TEXT } else { WEAK };
        kit::paint_icon(ui.painter(), Rect::from_center_size(b.center() - vec2(0.0, 8.0), Vec2::ZERO), icon, c);
        ui.painter().text(b.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, name, kit::font(11.0), c);
        if on {
            ui.painter().rect_filled(b.with_min_y(b.bottom() - 2.0).shrink2(vec2(8.0, 0.0)), 1.0, ACCENT);
        }
        if resp.clicked() {
            e.prefs.tab = t;
            match t {
                Tab::Fix => e.take(Tool::Remove),
                _ if e.tool == Tool::Remove || (e.tool == Tool::Crop && t != Tab::Shape) => e.take(Tool::Hand),
                Tab::Shape if e.tool != Tool::Crop => e.take(Tool::Hand),
                _ if matches!(e.tool, Tool::Pick | Tool::White) && t != Tab::Color => e.take(Tool::Hand),
                _ => {}
            }
        }
    }
}

// ---------------------------------------------------------------- layers

/// Parts of the panel that concern the selected layer or the whole photo.
fn layered(ui: &mut Ui, e: &mut Editor, tab: Tab) {
    if !e.hidden.is_empty() {
        let hidden: Vec<_> = e.hidden.iter().map(|h| tr(h)).collect();
        note(ui, &trf("Lightroom also used this here: {}. Blesk can't show it, but it stays in the photo's settings.", &[&hidden.join(", ")]));
        ui.add_space(4.0);
    }
    section(ui, tr("Layers"), false, |ui| layers(ui, e));
    if e.chosen.is_none() && e.tool.paints() {
        section(ui, tr("Brush"), false, |ui| brush(ui, e));
    }
    if let Some(l) = e.chosen.and_then(|i| e.look.locals.get(i)) {
        if l.foreign {
            note(ui, tr("This layer was selected in Lightroom by AI or by a color range. Blesk can't draw it, but it stays in the photo's settings."));
            return;
        }
        if l.old {
            note(ui, tr("This layer comes from an older Lightroom. Blesk shows it, but it can only be changed in Lightroom."));
            return;
        }
        section(ui, tr("Where the layer applies"), false, |ui| reach(ui, e));
    }
    if let Some(l) = e.layer() {
        note(ui, &trf("The sliders below change only the layer {}.", &[&l.name]));
        ui.add_space(3.0);
    }
    match tab {
        Tab::Light => light_tab(ui, e),
        Tab::Color => color_tab(ui, e),
        _ => detail_tab(ui, e),
    }
}

fn layers(ui: &mut Ui, e: &mut Editor) {
    let mut choose = None;
    if layer_row(ui, 0, Icon::Grid, tr("Background – whole photo"), e.chosen.is_none(), None).0.clicked() {
        choose = Some(None);
    }
    let mut remove = None;
    for i in 0..e.look.locals.len() {
        let l = &e.look.locals[i];
        let icon = match l.parts.first().map(|p| Kind::of(&p.area)) {
            Some(Kind::Brush) => Icon::Brush,
            Some(Kind::Line) => Icon::Line,
            Some(Kind::Round) => Icon::Round,
            Some(Kind::Light) => Icon::Light,
            None => Icon::Mask,
        };
        let (resp, eye) = layer_row(ui, i + 1, icon, &l.name, e.chosen == Some(i), Some(l.on));
        if eye {
            let l = &mut Arc::make_mut(&mut e.look.locals)[i];
            l.on = !l.on;
        } else if resp.clicked() {
            choose = Some(Some(i));
        }
        resp.context_menu(|ui| {
            if ui.button(tr("Duplicate")).clicked() {
                e.duplicate_layer(i);
                ui.close();
            }
            if ui.button(tr("Remove")).clicked() {
                remove = Some(i);
                ui.close();
            }
        });
    }
    if let Some(c) = choose {
        e.choose(c);
    }
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.menu_button(tr("+ New layer"), |ui| {
            for (k, name) in [
                (Kind::Brush, tr("Brush – paint it on the photo")),
                (Kind::Line, tr("Gradient – for example the sky")),
                (Kind::Round, tr("Circle – for example a face")),
                (Kind::Light, tr("By brightness – light or dark places")),
            ] {
                if ui.button(name).clicked() {
                    match k {
                        Kind::Brush => e.add_layer(k.start(), tr("Brush")),
                        Kind::Light => e.add_layer(k.start(), tr("Brightness")),
                        _ => {
                            e.choose(None);
                            e.take(k.tool());
                        }
                    }
                    ui.close();
                }
            }
            for (z, name) in [
                (Zone::Sky, tr("Sky – Blesk finds it")),
                (Zone::Subject, tr("Subject – what stands out")),
                (Zone::Behind, tr("Background – everything else")),
            ] {
                if ui.button(name).clicked() {
                    e.find_zone(z);
                    ui.close();
                }
            }
            if ui.button(tr("Object – click a person or a thing")).clicked() {
                e.take(Tool::Thing);
                ui.close();
            }
            if ui.button(tr("By color – click it with the picker")).clicked() {
                e.take(Tool::Pick);
                ui.close();
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let Some(i) = e.chosen else { return };
            if icon_button(ui, Icon::Bin, tr("Remove layer"), false, true).clicked() {
                remove = Some(i);
            }
            if icon_button(ui, Icon::Copy, tr("Duplicate layer"), false, true).clicked() {
                e.duplicate_layer(i);
            }
        });
    });
    if let Some(i) = remove {
        e.remove_layer(i);
    }
    if let Some(l) = e.layer_mut() {
        ui.add_space(3.0);
        slide_at(ui, tr("Layer strength"), &mut l.amount, [0.0, 2.0], 1.0, "%", None);
    }
}

/// Row of the layer list. The second value says that turning on or off was clicked.
fn layer_row(ui: &mut Ui, n: usize, icon: Icon, name: &str, chosen: bool, on: Option<bool>) -> (Response, bool) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
    let mut eye = false;
    let p = ui.painter().clone();
    if chosen || resp.hovered() {
        p.rect_filled(r, 2.0, if chosen { RAISED } else { HOVER });
    }
    if chosen {
        p.rect_filled(r.with_max_x(r.left() + 2.5), 0.0, ACCENT);
    }
    let shown = on.unwrap_or(true);
    if let Some(on) = on {
        let b = Rect::from_center_size(pos2(r.left() + 17.0, r.center().y), vec2(24.0, 24.0));
        eye = ui.interact(b, ui.scope_id().with(("eye", n)), Sense::click()).on_hover_text(tr("Turn the layer on or off")).clicked();
        let c = Rect::from_center_size(b.center(), vec2(12.0, 12.0));
        p.rect(c, 2.0, if on { ACCENT } else { BG }, Stroke::new(1.0, LINE), StrokeKind::Middle);
        if on {
            let v = vec![c.min + vec2(2.8, 6.2), c.min + vec2(5.2, 8.6), c.min + vec2(9.4, 3.4)];
            p.add(Form::line(v, Stroke::new(1.6, Color32::BLACK)));
        }
    }
    let c = if shown { TEXT } else { WEAK };
    kit::paint_icon(&p, Rect::from_center_size(pos2(r.left() + 42.0, r.center().y), Vec2::ZERO), icon, if chosen { ACCENT } else { WEAK });
    kit::text_in(&p, r.with_min_x(r.left() + 58.0), Align2::LEFT_CENTER, name, 12.5, c);
    (resp, eye)
}

fn brush(ui: &mut Ui, e: &mut Editor) {
    let b = &mut e.prefs.brush;
    size(ui, &mut b.size);
    slide_at(ui, tr("Edge hardness"), &mut b.hard, [0.0, 1.0], 0.3, "%", None);
    slide_at(ui, tr("Stroke strength"), &mut b.flow, [0.05, 1.0], 0.8, "%", None);
}

/// A row of large buttons with an icon: tool, name, whether it can be used.
fn modes(ui: &mut Ui, all: &[(Tool, Icon, &str, bool)], now: Tool) -> Option<Tool> {
    let mut out = None;
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let w = r.width() / all.len() as f32;
    for (i, (t, icon, name, can)) in all.iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height())).shrink2(vec2(2.0, 0.0));
        let resp = ui.interact(b, Id::unique(("edit-mode", *name)), if *can { Sense::click() } else { Sense::hover() });
        let on = *t == now;
        let fill = if on { RAISED } else if *can && resp.hovered() { HOVER } else { BG };
        let c = if !can { Color32::from_gray(86) } else if on { ACCENT } else { TEXT };
        let line = if on { Stroke::new(1.5, ACCENT) } else { Stroke::new(1.0, LINE) };
        ui.painter().rect(b, 4.0, fill, line, StrokeKind::Inside);
        kit::paint_icon(ui.painter(), Rect::from_center_size(b.center() - vec2(0.0, 8.0), Vec2::ZERO), *icon, c);
        ui.painter().text(b.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, name, kit::font(11.5), c);
        if resp.clicked() {
            out = Some(*t);
        }
    }
    ui.add_space(4.0);
    out
}

/// Where the selected layer applies: first what it came from, then manual corrections with the brush.
fn reach(ui: &mut Ui, e: &mut Editor) {
    let Some(l) = e.layer() else { return };
    let (drawn, fixed) = (Kind::Brush.tool(), stage::by_hand(l) < l.parts.len());
    let only_drawn = l.parts.iter().all(|p| Kind::of(&p.area).tool() == drawn);
    // The main shape of the layer, or the one a person chose in what it is made of.
    let shaped = |i: &usize| l.parts.get(*i).is_some_and(|p| Kind::of(&p.area) != Kind::Brush);
    let main = Some(e.part_of).filter(shaped).or_else(|| (0..l.parts.len()).find(shaped));
    match main.map(|i| (i, l.parts[i].area.clone())) {
        Some((i, Area::Light(was))) => {
            let mut v = was;
            light_range(ui, &mut v);
            if v != was
                && let Some(p) = e.layer_mut().and_then(|l| l.parts.get_mut(i))
            {
                p.area = Area::Light(v);
                e.show_mask = true;
            }
            ui.add_space(6.0);
        }
        Some((i, Area::Round { .. })) => {
            if let Some(Part { area: Area::Round { feather, .. }, .. }) = e.layer_mut().and_then(|l| l.parts.get_mut(i)) {
                slide_at(ui, tr("Edge softness"), feather, [0.0, 1.0], 0.5, "%", None);
            }
            ui.add_space(6.0);
        }
        _ => {}
    }

    let shape = e.shape_tool();
    let mut all = vec![(Tool::Brush, Icon::Brush, tr("Add"), true), (Tool::Eraser, Icon::Eraser, tr("Erase"), true)];
    if shape != Tool::Hand {
        all.insert(0, (shape, if shape == Tool::Line { Icon::Line } else { Icon::Round }, tr("Move"), true));
    }
    if !only_drawn || fixed {
        all.push((Tool::Restore, Icon::Undo, tr("Restore"), fixed));
    }
    if let Some(t) = modes(ui, &all, e.tool) {
        // A second click puts the brush away.
        e.take(if e.tool == t { shape } else { t });
    }
    note(ui, match e.tool {
        Tool::Brush => tr("Paint over the photo where the layer should also apply. Hold Alt to erase."),
        Tool::Eraser => tr("Paint over the photo where the layer should not apply. Hold Alt to add."),
        Tool::Restore => tr("Paint over a place you corrected with the brush and it goes back to how it was."),
        Tool::Line | Tool::Round => tr("Drag the points on the photo. With the brush you can add or erase places."),
        _ => tr("Choose whether to add or erase, then paint over the photo."),
    });
    if e.tool.paints() {
        ui.add_space(3.0);
        brush(ui, e);
    }
    ui.add_space(5.0);
    let mut red = e.show_mask;
    if ui.checkbox(&mut red, tr("Show in red where it applies (M)")).changed() {
        e.flip_mask();
    }
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        if ui.button(tr("Invert")).on_hover_text(tr("The layer will apply where it didn't apply before")).clicked()
            && let Some(l) = e.layer_mut()
        {
            stage::invert(l);
        }
        let b = egui::Button::new(tr("Clear brush corrections"));
        if fixed
            && ui.add(b).on_hover_text(tr("Everything added and erased with the brush is cleared, the layer's settings stay")).clicked()
            && let Some(l) = e.layer_mut()
        {
            l.parts.truncate(stage::by_hand(l));
            e.take(shape);
        }
    });
    more(ui, tr("What the layer is made of"), |ui| parts(ui, e));
}

/// Details most people do not need; hidden until someone opens them.
fn more(ui: &mut Ui, name: &str, body: impl FnOnce(&mut Ui)) {
    let id = Id::unique(("edit-more", name));
    let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    ui.add_space(3.0);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let c = if resp.hovered() { TEXT } else { WEAK };
    let icon = Rect::from_center_size(pos2(r.left() + 5.0, r.center().y), Vec2::ZERO);
    kit::paint_icon(ui.painter(), icon, if open { Icon::Down } else { Icon::Forward }, c);
    ui.painter().text(pos2(r.left() + 18.0, r.center().y), Align2::LEFT_CENTER, name, kit::font(12.0), c);
    if open {
        ui.push_id(name, body);
    }
}

/// Ready-made brightness ranges.
const READY: [[f32; 4]; 3] = [[0.0, 0.0, 0.2, 0.45], [0.15, 0.35, 0.65, 0.85], [0.55, 0.8, 1.0, 1.0]];

/// Moves an edge of the brightness range (0 lower, 1 upper) and keeps its softness `soft`.
fn move_edge(v: &mut [f32; 4], edge: usize, to: f32, soft: f32) {
    let to = (to.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    if edge == 0 {
        v[1] = to.min(v[2]);
        v[0] = (v[1] - soft).max(0.0);
    } else {
        v[2] = to.max(v[1]);
        v[3] = (v[2] + soft).min(1.0);
    }
}

/// Softness of an edge; at the very end of the scale it is not visible, then the other one counts.
fn softness(v: &[f32; 4], edge: usize) -> f32 {
    let (low, high) = (v[1] - v[0], v[3] - v[2]);
    match edge {
        0 if v[1] > 0.0 => low,
        1 if v[2] < 1.0 => high,
        _ => low.max(high),
    }
}

/// Band from dark to light with two handles; the selected brightness is red on it as on the photo.
fn light_range(ui: &mut Ui, v: &mut [f32; 4]) {
    let now = READY.iter().position(|r| r == v).unwrap_or(9);
    if let Some(i) = choice(ui, &[tr("Shadows"), tr("Midtones"), tr("Highlights")], now) {
        *v = READY[i];
    }
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click_and_drag());
    let track = Rect::from_min_max(pos2(r.left() + 6.0, r.top() + 6.0), pos2(r.right() - 6.0, r.top() + 24.0));
    let at = |k: f32| track.left() + track.width() * k;
    let id = Id::unique("edit-range");
    if let Some(q) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on()) {
        let to = (q.x - track.left()) / track.width();
        let held: Option<(usize, f32)> = ui.data(|d| d.get_temp(id)).flatten();
        let (edge, soft) = held.unwrap_or_else(|| {
            let (a, b) = ((to - v[1]).abs(), (to - v[2]).abs());
            let edge = usize::from(b < a || (a == b && to > v[2]));
            (edge, softness(v, edge))
        });
        ui.data_mut(|d| d.insert_temp(id, Some((edge, soft))));
        move_edge(v, edge, to, soft);
    } else {
        ui.data_mut(|d| d.insert_temp(id, None::<(usize, f32)>));
    }
    let p = ui.painter();
    gradient(p, track, &[Color32::from_gray(12), Color32::from_gray(245)]);
    let mut m = Mesh::default();
    for (i, (k, a)) in [(v[0], 0.0), (v[1], 1.0), (v[2], 1.0), (v[3], 0.0)].into_iter().enumerate() {
        let c = Color32::from_rgb(225, 40, 40).gamma_multiply(0.62 * a);
        m.colored_vertex(pos2(at(k), track.top()), c);
        m.colored_vertex(pos2(at(k), track.bottom()), c);
        if i > 0 {
            let n = i as u32 * 2;
            m.add_triangle(n - 2, n - 1, n);
            m.add_triangle(n - 1, n, n + 1);
        }
    }
    p.add(m);
    p.rect_stroke(track, 1.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    for k in [v[1], v[2]] {
        let b = Rect::from_center_size(pos2(at(k), track.center().y), vec2(7.0, track.height() + 7.0));
        p.rect(b, 2.5, Color32::from_gray(225), Stroke::new(1.0, Color32::BLACK), StrokeKind::Outside);
    }
    let y = r.bottom() - 8.0;
    p.text(pos2(track.left(), y), Align2::LEFT_CENTER, tr("dark"), kit::font(11.0), WEAK);
    p.text(pos2(track.right(), y), Align2::RIGHT_CENTER, tr("light"), kit::font(11.0), WEAK);
    let t = format!("{:.0} – {:.0}{}", v[1] * 100.0, v[2] * 100.0, lang::percent());
    p.text(pos2(track.center().x, y), Align2::CENTER_CENTER, t, kit::font(11.5), TEXT);
    if resp.hovered() {
        ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let was = softness(v, 0).max(softness(v, 1));
    let mut soft = was;
    slide_at(ui, tr("Smoothness"), &mut soft, [0.0, 1.0], 0.25, "%", None);
    if soft != was {
        (v[0], v[3]) = ((v[1] - soft).max(0.0), (v[2] + soft).min(1.0));
    }
}

/// Brush size; the square root gives a finer step for small ones.
fn size(ui: &mut Ui, v: &mut f32) {
    let was = (*v / 0.25).sqrt();
    let mut k = was;
    slide_at(ui, tr("Size"), &mut k, [0.0, 1.0], 0.45, "%", None);
    if k != was {
        *v = (k * k * 0.25).max(0.002);
    }
}

/// What the area of the layer is made of.
fn parts(ui: &mut Ui, e: &mut Editor) {
    let (mut remove, mut choose, mut add) = (None, None, None);
    let part = e.part_of;
    let Some(l) = e.layer_mut() else { return };
    let many = l.parts.len() > 1;
    for (i, p) in l.parts.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                let what = match (Kind::of(&p.area), p.value > 0.0) {
                    (Kind::Brush, true) => tr("Added with the brush").to_owned(),
                    (Kind::Brush, false) => tr("Erased with the brush").to_owned(),
                    (k, true) => k.name().to_owned(),
                    (k, false) => trf("Taken away: {}", &[&k.name()]),
                };
                let b = egui::Button::new(what).selected(i == part);
                if ui.add(b.min_size(vec2(148.0, 22.0))).clicked() {
                    choose = Some(i);
                }
                ui.checkbox(&mut p.inverted, tr("Invert"));
                if many && icon_button(ui, Icon::Close, tr("Remove this part"), false, true).clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        for (name, value) in [(tr("Add another part"), 1.0), (tr("Take a part away"), 0.0)] {
            ui.menu_button(name, |ui| {
                for (k, t) in Kind::ALL {
                    if ui.button(tr(t)).clicked() {
                        add = Some((k, value));
                        ui.close();
                    }
                }
            });
        }
    });
    ui.add_space(3.0);
    if let Some(i) = remove {
        l.parts.remove(i);
        choose = Some(0);
    }
    if let Some((k, value)) = add {
        l.parts.push(Part { area: k.start(), inverted: false, value });
        choose = Some(l.parts.len() - 1);
    }
    if let Some(i) = choose {
        let tool = l.parts.get(i).map_or(Tool::Hand, |p| match Kind::of(&p.area) {
            Kind::Brush if p.value == 0.0 => Tool::Eraser,
            k => k.tool(),
        });
        e.part_of = i;
        e.take(tool);
        return;
    }
    if let Some(Area::Light(v)) = l.parts.get_mut(part).map(|p| &mut p.area) {
        let (mut low, mut high) = (v[1], v[2]);
        let mut soft = [v[1] - v[0], v[3] - v[2]];
        slide(ui, tr("From brightness"), &mut low, [0.0, 1.0], "%", None);
        slide_at(ui, tr("To brightness"), &mut high, [0.0, 1.0], 1.0, "%", None);
        slide(ui, tr("Smooth low end"), &mut soft[0], [0.0, 1.0], "%", None);
        slide(ui, tr("Smooth high end"), &mut soft[1], [0.0, 1.0], "%", None);
        let new = [low - soft[0], low, high.max(low), high.max(low) + soft[1]].map(|x| x.clamp(0.0, 1.0));
        if v.iter().zip(&new).any(|(a, b)| (a - b).abs() > 1e-4) {
            *v = new;
            e.show_mask = true;
        }
    }
}

// ---------------------------------------------------------------- light

fn light_tab(ui: &mut Ui, e: &mut Editor) {
    let most = if e.layer().is_some() { 4.0 } else { 5.0 };
    // The same sliders apply to the selected layer or to the whole photo.
    macro_rules! both {
        ($f:ident) => {
            match e.chosen {
                Some(i) => &mut Arc::make_mut(&mut e.look.locals)[i].look.$f,
                None => &mut e.look.$f,
            }
        };
    }
    if e.chosen.is_none() {
        ui.horizontal(|ui| {
            let b = ui.button(tr("Auto##light")).on_hover_text(tr("Sets exposure, dynamic range and vibrance by the photo (A)"));
            if b.clicked() {
                e.auto_light();
            }
            if e.has_camera() {
                let on = e.look.camera.is_some();
                let b = ui.add(egui::Button::new(tr("Colors from the camera")).selected(on));
                if b.on_hover_text(tr("The photo gets the colors and light of the picture the camera made itself. Your edits go on top of them.")).clicked() {
                    e.camera_colors();
                }
            }
        });
        ui.add_space(4.0);
    }
    let dirty = *both!(exposure) != 0.0 || *both!(contrast) != 0.0;
    if section(ui, tr("Exposure"), dirty, |ui| {
        slide(ui, tr("Exposure"), both!(exposure), [-most, most], "EV", None);
        slider(ui, tr("Contrast"), both!(contrast));
    }) {
        (*both!(exposure), *both!(contrast)) = (0.0, 0.0);
    }
    let dirty = *both!(highlights) != 0.0 || *both!(shadows) != 0.0 || *both!(whites) != 0.0 || *both!(blacks) != 0.0;
    if section(ui, tr("Dynamic range"), dirty, |ui| {
        slider(ui, tr("Highlights"), both!(highlights));
        slider(ui, tr("Shadows"), both!(shadows));
        slider(ui, tr("Whites"), both!(whites));
        slider(ui, tr("Blacks"), both!(blacks));
    }) {
        (*both!(highlights), *both!(shadows)) = (0.0, 0.0);
        (*both!(whites), *both!(blacks)) = (0.0, 0.0);
    }
    if e.chosen.is_some() {
        note(ui, tr("The curve applies to the whole photo, you'll find it on the Background layer."));
        return;
    }
    let dirty = e.look.extra.as_ref().is_some_and(|x| x.curves.iter().any(|c| !c.is_empty()));
    if section(ui, tr("Curve"), dirty, |ui| curve(ui, e)) {
        e.look.tweak(|x| x.curves = Default::default());
    }
}

/// The curve point under the mouse or a new one; the points stay sorted.
fn grab(p: &mut Vec<[f32; 2]>, at: [f32; 2], near: [f32; 2]) -> Option<usize> {
    if let Some(i) = p.iter().position(|q| (q[0] - at[0]).abs() < near[0] && (q[1] - at[1]).abs() < near[1]) {
        return Some(i);
    }
    let i = p.iter().position(|q| q[0] > at[0])?;
    if i == 0 || p.len() >= 16 || at[0] - p[i - 1][0] < 0.02 || p[i][0] - at[0] < 0.02 {
        return None;
    }
    p.insert(i, at);
    Some(i)
}

fn move_point(p: &mut [[f32; 2]], i: usize, to: [f32; 2]) {
    let low = if i == 0 { 0.0 } else { p[i - 1][0] + 0.02 };
    let high = if i + 1 == p.len() { 1.0 } else { p[i + 1][0] - 0.02 };
    // Lightroom has whole numbers from 0 to 255 on the curve.
    let whole = |v: f32| (v * 255.0).round() / 255.0;
    p[i] = [whole(to[0].clamp(low, high.max(low))), whole(to[1].clamp(0.0, 1.0))];
}

fn curve(ui: &mut Ui, e: &mut Editor) {
    if let Some(i) = choice(ui, &["RGB", tr("Red"), tr("Green"), tr("Blue")], e.prefs.channel) {
        e.prefs.channel = i;
    }
    let n = e.prefs.channel;
    let color = [Color32::from_gray(215), Color32::from_rgb(235, 90, 80), Color32::from_rgb(95, 200, 95), Color32::from_rgb(95, 140, 245)][n];
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 190.0), Sense::click_and_drag());
    let p = ui.painter_at(r.expand(6.0));
    p.rect_filled(r, 2.0, Color32::from_gray(22));
    for k in 1..4 {
        let (x, y) = (r.left() + r.width() * k as f32 / 4.0, r.top() + r.height() * k as f32 / 4.0);
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, Color32::from_gray(38)));
        p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, Color32::from_gray(38)));
    }
    if let Some(h) = &e.hist {
        hill(&p, r, &h[n], color.gamma_multiply(0.14));
    }
    let mut pts = e.look.extra.as_ref().map(|x| x.curves[n].clone()).unwrap_or_default();
    if pts.len() < 2 {
        pts = vec![[0.0, 0.0], [1.0, 1.0]];
    }
    let old = pts.clone();
    let id = Id::unique("edit-curve");
    let mut held: Option<usize> = ui.data(|d| d.get_temp(id)).flatten();
    let at = |q: Pos2| [(q.x - r.left()) / r.width(), (r.bottom() - q.y) / r.height()];
    let on = |q: [f32; 2]| pos2(r.left() + r.width() * q[0], r.bottom() - r.height() * q[1]);
    let near = [11.0 / r.width(), 11.0 / r.height()];
    let pressed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    match resp.interact_pointer_pos() {
        Some(q) if pressed => held = grab(&mut pts, at(q), near),
        Some(q) if resp.is_pointer_button_down_on() => {
            if let Some(i) = held.filter(|i| *i < pts.len()) {
                let inner = i > 0 && i + 1 < pts.len();
                if inner && !r.expand(34.0).contains(q) {
                    pts.remove(i);
                    held = None;
                } else {
                    move_point(&mut pts, i, at(q));
                }
            }
        }
        _ => {}
    }
    if resp.double_clicked() {
        if let Some(i) = held.filter(|i| *i > 0 && i + 1 < pts.len()) {
            pts.remove(i);
        }
        held = None;
    }
    if !resp.is_pointer_button_down_on() {
        held = None;
    }
    ui.data_mut(|d| d.insert_temp(id, held));
    if pts != old {
        let plain = pts == [[0.0, 0.0], [1.0, 1.0]];
        let new = if plain { Vec::new() } else { pts.clone() };
        e.look.tweak(|x| x.curves[n] = new);
    }
    p.line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.0, Color32::from_gray(60)));
    let s = Spline::new(&pts);
    let line = (0..=96).map(|i| {
        let x = i as f32 / 96.0;
        on([x, s.as_ref().map_or(x, |s| s.at(x)).clamp(0.0, 1.0)])
    });
    p.add(Form::line(line.collect(), Stroke::new(1.6, color)));
    for (i, q) in pts.iter().enumerate() {
        p.circle(on(*q), 4.0, if held == Some(i) { ACCENT } else { color }, Stroke::new(1.0, LINE));
    }
    resp.on_hover_text_at_pointer(tr("Click and drag. A point disappears when you drag it away or double-click it."));
}

// ---------------------------------------------------------------- color

fn color_tab(ui: &mut Ui, e: &mut Editor) {
    if let Some(l) = e.layer_mut() {
        layer_colors(ui, l);
        note(ui, tr("The color editor and color balance apply to the whole photo, you'll find them on the Background layer."));
        return;
    }
    let raw = e.is_raw();
    let shot = e.photo.and_then(|p| p.facts.white).filter(|_| raw);
    let l = &e.look;
    let dirty = l.white.is_some() || l.temperature != 0.0 || l.tint != 0.0;
    if section(ui, tr("White balance"), dirty, |ui| {
        match shot {
            Some(shot) => kelvin(ui, &mut e.look.white, shot),
            None => {
                slide(ui, tr("Temperature"), &mut e.look.temperature, ONE, "", Some(&WARMTH));
                slide(ui, tr("Tint"), &mut e.look.tint, ONE, "", Some(&TINTS));
            }
        }
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Auto##light")).on_hover_text(tr("Balances the colors by the whole photo")).clicked() {
                e.auto_white();
            }
            let b = egui::Button::new(tr("Pick a gray place")).selected(e.tool == Tool::White);
            if ui.add(b).on_hover_text(tr("Click something that should be gray or white and the colors balance out (W)")).clicked() {
                e.take(if e.tool == Tool::White { Tool::Hand } else { Tool::White });
            }
        });
    }) {
        (e.look.white, e.look.temperature, e.look.tint) = (None, 0.0, 0.0);
    }
    let gray = e.look.extra.as_ref().is_some_and(|x| x.gray);
    let dirty = e.look.vibrance != 0.0 || e.look.saturation != 0.0 || gray;
    if section(ui, tr("Saturation"), dirty, |ui| {
        slider(ui, tr("Vibrance"), &mut e.look.vibrance);
        slider(ui, tr("Saturation"), &mut e.look.saturation);
        let mut on = gray;
        if ui.checkbox(&mut on, tr("Black and white")).changed() {
            e.look.tweak(|x| x.gray = on);
        }
    }) {
        (e.look.vibrance, e.look.saturation) = (0.0, 0.0);
        e.look.tweak(|x| x.gray = false);
    }
    let bands = e.look.extra.as_ref().is_some_and(|x| x.bands != [[0.0; 8]; 3]);
    let dirty = bands || !e.look.colors.is_empty();
    if section(ui, tr("Color editor"), dirty, |ui| {
        if let Some(i) = choice(ui, &[tr("Basic"), tr("Picked color")], usize::from(e.prefs.picked)) {
            e.prefs.picked = i == 1;
        }
        if e.prefs.picked { picked(ui, e) } else { basic(ui, e, gray) }
    }) {
        e.look.tweak(|x| x.bands = [[0.0; 8]; 3]);
        e.look.colors = Arc::default();
        (e.swatch, e.show_color) = (0, false);
    }
    let dirty = e.look.extra.as_ref().is_some_and(|x| x.grade != [[0.0; 3]; 4] || x.balance != 0.0);
    if section(ui, tr("Color balance"), dirty, |ui| balance(ui, e)) {
        e.look.tweak(|x| (x.grade, x.balance) = ([[0.0; 3]; 4], 0.0));
    }
}

fn layer_colors(ui: &mut Ui, l: &mut Local) {
    let s = &mut l.look;
    if section(ui, tr("White balance"), s.temperature != 0.0 || s.tint != 0.0, |ui| {
        slide(ui, tr("Temperature"), &mut s.temperature, ONE, "", Some(&WARMTH));
        slide(ui, tr("Tint"), &mut s.tint, ONE, "", Some(&TINTS));
    }) {
        (s.temperature, s.tint) = (0.0, 0.0);
    }
    if section(ui, tr("Layer color"), s.hue != 0.0 || s.saturation != 0.0, |ui| {
        slide(ui, tr("Shift colors"), &mut s.hue, [-180.0, 180.0], "°", Some(&HUES));
        slider(ui, tr("Saturation"), &mut s.saturation);
    }) {
        (s.hue, s.saturation) = (0.0, 0.0);
    }
    if section(ui, tr("Colorize"), s.toning != [0.0; 2], |ui| {
        slide(ui, tr("Color"), &mut s.toning[0], [0.0, 360.0], "1", Some(&RAINBOW));
        slide(ui, tr("Amount"), &mut s.toning[1], [0.0, 1.0], "%", None);
    }) {
        s.toning = [0.0; 2];
    }
}

const BANDS: [(&str, f32); 8] = [
    (mark("Red"), 0.0),
    (mark("Orange"), 30.0),
    (mark("Yellow"), 60.0),
    (mark("Green"), 120.0),
    (mark("Aqua"), 180.0),
    (mark("Blue"), 240.0),
    (mark("Purple"), 275.0),
    (mark("Magenta"), 315.0),
];

fn hue(h: f32, max: f32, d: f32) -> Color32 {
    rgb(edit::from_hue(h.rem_euclid(360.0), max, d))
}

fn basic(ui: &mut Ui, e: &mut Editor, gray: bool) {
    let bands = e.look.extra.as_ref().map_or([[0.0; 8]; 3], |x| x.bands);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let w = r.width() / 8.0;
    for (i, (name, h)) in BANDS.into_iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()));
        let resp = ui.interact(b, Id::unique(("edit-band", i)), Sense::click()).on_hover_text(tr(name));
        let p = ui.painter();
        p.rect_filled(b.shrink2(vec2(2.0, 4.0)), 2.0, hue(h, 0.85, 0.65));
        if i == e.prefs.band {
            p.rect_stroke(b.shrink2(vec2(1.0, 3.0)), 3.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Middle);
        }
        if (0..3).any(|k| bands[k][i] != 0.0) {
            p.circle(b.center(), 2.5, Color32::BLACK, Stroke::new(1.0, Color32::WHITE));
        }
        if resp.clicked() {
            e.prefs.band = i;
        }
    }
    let i = e.prefs.band.min(7);
    let mut v = [bands[0][i], bands[1][i], bands[2][i]];
    let h = BANDS[i].1;
    ui.add_space(2.0);
    if gray {
        slider(ui, tr("Lightness in gray"), &mut v[2]);
    } else {
        let side = [hue(h - 30.0, 0.85, 0.65), hue(h, 0.85, 0.65), hue(h + 30.0, 0.85, 0.65)];
        slide(ui, tr("Hue"), &mut v[0], ONE, "", Some(&side));
        slide(ui, tr("Saturation"), &mut v[1], ONE, "", Some(&[Color32::from_gray(120), hue(h, 0.85, 0.8)]));
        slide(ui, tr("Lightness"), &mut v[2], ONE, "", Some(&[hue(h, 0.25, 0.2), hue(h, 0.95, 0.5)]));
    }
    if v != [bands[0][i], bands[1][i], bands[2][i]] {
        e.look.tweak(|x| (0..3).for_each(|k| x.bands[k][i] = v[k]));
    }
}

/// Editor of the color chosen with the picker.
fn picked(ui: &mut Ui, e: &mut Editor) {
    e.swatch = e.swatch.min(e.look.colors.len().saturating_sub(1));
    ui.horizontal(|ui| {
        if icon_button(ui, Icon::Pipette, tr("Pick a color from the photo (P)"), e.tool == Tool::Pick, true).clicked() {
            e.take(if e.tool == Tool::Pick { Tool::Hand } else { Tool::Pick });
        }
        for (i, s) in e.look.colors.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(23.0, 23.0), Sense::click());
            let p = ui.painter();
            // The original color on top, what becomes of it below.
            p.rect_filled(r.with_max_y(r.center().y), 2.0, rgb(s.color()));
            p.rect_filled(r.with_min_y(r.center().y), 2.0, rgb(s.result()));
            if i == e.swatch {
                p.rect_stroke(r.expand(1.5), 3.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Middle);
            }
            if resp.clicked() {
                e.swatch = i;
            }
        }
    });
    let Some(mut s) = e.look.colors.get(e.swatch).copied() else {
        note(ui, tr("Click a color in the photo with the picker. Then you change only that color and similar ones."));
        return;
    };
    ui.add_space(4.0);
    range_wheel(ui, &mut s);
    let h = s.at[0];
    let wide = |d: f32| rgb(color::from_hsv([(h + d).rem_euclid(6.0), 0.75, 0.5]));
    slide(ui, tr("Hue"), &mut s.shift[0], ONE, "", Some(&[wide(-0.58), wide(0.0), wide(0.58)]));
    slide(ui, tr("Saturation"), &mut s.shift[1], ONE, "", Some(&[Color32::from_gray(120), wide(0.0)]));
    slider(ui, tr("Lightness"), &mut s.shift[2]);
    slider(ui, tr("Variance"), &mut s.variance);
    ui.add_space(3.0);
    slide_at(ui, tr("Selection width"), &mut s.range, [0.0, 1.0], 0.5, "%", None);
    let was = s.hue_span();
    let mut span = was;
    slide_at(ui, tr("Hue range"), &mut span[0], [0.05, 1.0], 1.0, "%", None);
    slide_at(ui, tr("Smoothness"), &mut span[1], [0.0, 1.0], 0.67, "%", None);
    if span != was {
        s.set_hue_span(span);
    }
    if e.look.colors[e.swatch] != s {
        Arc::make_mut(&mut e.look.colors)[e.swatch] = s;
    }
    ui.add_space(3.0);
    ui.checkbox(&mut e.show_color, tr("Show only the picked color, the rest in gray"));
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        let tip = tr("Everything of this color becomes a layer with its own sliders; you can paint into it and erase from it");
        if ui.button(tr("Create a layer from the color")).on_hover_text(tip).clicked() {
            e.layer_from_color();
        }
        if icon_button(ui, Icon::Bin, tr("Remove the picked color"), false, true).clicked() {
            Arc::make_mut(&mut e.look.colors).remove(e.swatch);
            e.show_color &= !e.look.colors.is_empty();
        }
    });
}

/// A wheel that shows what the selection catches; dragging its edge changes its width.
fn range_wheel(ui: &mut Ui, s: &mut Swatch) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 148.0), Sense::click_and_drag());
    let (o, big) = (r.center(), 68.0);
    if let Some(q) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
        let a = (-(q.y - o.y)).atan2(q.x - o.x).to_degrees() / 60.0;
        let far = ((a - s.at[0] + 3.0).rem_euclid(6.0) - 3.0).abs();
        let now = (s.span()[3] - s.at[0]).max(0.02);
        let [w, soft] = s.hue_span();
        s.set_hue_span([(w * far / now).clamp(w * 0.8, w * 1.25), soft]);
    }
    let p = ui.painter();
    disc(p, o, big, |a| rgb(color::from_hsv([a * 6.0, 0.9, 0.5])));
    let [a, b, c, d] = s.span().map(|h| h * 60.0);
    // What the selection does not catch is darkened.
    let mut m = Mesh::default();
    m.colored_vertex(o, Color32::from_black_alpha(170));
    let rest = (360.0 - (d - a)).max(0.0);
    for i in 0..=48u32 {
        m.colored_vertex(spot(o, big, d + rest * i as f32 / 48.0), Color32::from_black_alpha(170));
        if i > 0 {
            m.add_triangle(0, i, i + 1);
        }
    }
    p.add(m);
    for (h, w) in [(a, 1.5), (d, 1.5), (b, 0.7), (c, 0.7)] {
        p.line_segment([o, spot(o, big, h)], Stroke::new(w, Color32::WHITE));
    }
    knob(p, spot(o, big * s.at[1].min(1.0), s.at[0] * 60.0), rgb(s.color()));
    let to = color::hsv(s.result());
    if s.shift != [0.0; 3] {
        p.circle(spot(o, big * to[1].min(1.0), to[0] * 60.0), 3.5, rgb(s.result()), Stroke::new(1.0, Color32::BLACK));
    }
    if resp.hovered() {
        ui.set_cursor_icon(CursorIcon::Grab);
    }
    resp.on_hover_text_at_pointer(tr("Drag to widen or narrow the selection"));
}

// ---------------------------------------------------------------- color balance

fn balance(ui: &mut Ui, e: &mut Editor) {
    let mut x = e.look.extra.as_deref().cloned().unwrap_or_default();
    let old = x.clone();
    let w = (ui.available_width() - 6.0) * 0.5;
    for pair in [[0, 1], [2, 3]] {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 148.0), Sense::hover());
        for (n, i) in pair.into_iter().enumerate() {
            let cell = Rect::from_min_size(pos2(r.left() + (w + 6.0) * n as f32, r.top()), vec2(w, r.height()));
            wheel(ui, cell, [tr("Shadows"), tr("Midtones"), tr("Highlights"), tr("Whole photo")][i], &mut x.grade[i]);
        }
    }
    slider(ui, tr("Shadows / highlights"), &mut x.balance);
    if x != old {
        e.look.tweak(|v: &mut Extra| (v.grade, v.balance) = (x.grade, x.balance));
    }
}

/// Wheel for coloring: dragging chooses the color and its strength, brightness is under it.
fn wheel(ui: &mut Ui, cell: Rect, name: &str, g: &mut [f32; 3]) {
    let (o, big) = (pos2(cell.center().x, cell.top() + 68.0), 50.0);
    let zone = Rect::from_center_size(o, vec2(big, big) * 2.2);
    let resp = ui.interact(zone, Id::unique(("edit-wheel", name)), Sense::click_and_drag());
    if resp.double_clicked() {
        *g = [0.0, 0.0, g[2]];
    } else if let Some(q) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
        let d = q - o;
        let far = (d.length() / big).min(1.0);
        // Near the center the step is finer.
        let sat = (far.powf(1.5) * 100.0).round() / 100.0;
        *g = if sat == 0.0 { [0.0, 0.0, g[2]] } else { [(-d.y).atan2(d.x).to_degrees().rem_euclid(360.0).round() % 360.0, sat, g[2]] };
    }
    let track = Rect::from_center_size(pos2(o.x, cell.bottom() - 12.0), vec2(big * 2.0, 3.0));
    let bar = ui.interact(track.expand2(vec2(6.0, 8.0)), Id::unique(("edit-lum", name)), Sense::click_and_drag());
    if bar.double_clicked() {
        g[2] = 0.0;
    } else if let Some(q) = bar.interact_pointer_pos().filter(|_| bar.dragged() || bar.clicked()) {
        let v = (((q.x - track.left()) / track.width()).clamp(0.0, 1.0) * 2.0 - 1.0) * 100.0;
        g[2] = if v.abs() < 4.0 { 0.0 } else { v.round() / 100.0 };
    }
    let p = ui.painter();
    p.text(pos2(o.x, cell.top() + 7.0), Align2::CENTER_CENTER, name, kit::font(11.5), if *g == [0.0; 3] { WEAK } else { TEXT });
    disc(p, o, big, |a| hue(a * 360.0, 0.72, 0.6));
    let at = spot(o, big * g[1].powf(1.0 / 1.5), g[0]);
    p.line_segment([o, at], Stroke::new(1.0, Color32::from_black_alpha(120)));
    knob(p, at, if g[1] == 0.0 { Color32::from_gray(96) } else { hue(g[0], 0.9, 0.7) });
    p.rect_filled(track, 1.5, Color32::from_gray(20));
    let x = track.center().x + track.width() * 0.5 * g[2];
    p.rect_filled(Rect::from_two_pos(pos2(track.center().x, track.top()), pos2(x, track.bottom())), 1.5, ACCENT);
    p.circle(pos2(x, track.center().y), 4.5, Color32::from_gray(205), Stroke::new(1.0, LINE));
    bar.on_hover_text(tr("Brightness; double-click resets"));
    resp.on_hover_text_at_pointer(tr("Drag towards a color; double-click resets"));
}

// ---------------------------------------------------------------- detail, geometry, retouch

fn detail_tab(ui: &mut Ui, e: &mut Editor) {
    macro_rules! both {
        ($f:ident) => {
            match e.chosen {
                Some(i) => &mut Arc::make_mut(&mut e.look.locals)[i].look.$f,
                None => &mut e.look.$f,
            }
        };
    }
    let dirty = *both!(texture) != 0.0 || *both!(clarity) != 0.0 || *both!(dehaze) != 0.0;
    if section(ui, tr("Clarity"), dirty, |ui| {
        slider(ui, tr("Clarity"), both!(clarity));
        slider(ui, tr("Texture"), both!(texture));
        slider(ui, tr("Dehaze"), both!(dehaze));
    }) {
        (*both!(texture), *both!(clarity), *both!(dehaze)) = (0.0, 0.0, 0.0);
    }
    if e.chosen.is_none()
        && section(ui, tr("Vignette"), e.look.vignette != 0.0, |ui| {
            slider(ui, tr("Edges"), &mut e.look.vignette);
        })
    {
        e.look.vignette = 0.0;
    }
    if e.chosen.is_some() {
        return;
    }
    let plain = Fine::default();
    let f = &mut e.look.fine;
    if section(ui, tr("Sharpening"), f.sharp != 0.0, |ui| {
        slide_at(ui, tr("Amount"), &mut f.sharp, [0.0, 1.0], 0.0, "%", None);
        ui.add_enabled_ui(f.sharp > 0.0, |ui| {
            slide_at(ui, tr("Radius"), &mut f.radius, [0.5, 3.0], 1.0, " px", None);
            slide_at(ui, tr("Only edges"), &mut f.edges, [0.0, 1.0], 0.0, "%", None);
        });
    }) {
        (f.sharp, f.radius, f.edges) = (0.0, plain.radius, 0.0);
    }
    if section(ui, tr("Noise reduction"), f.noise != 0.0 || f.color != 0.0, |ui| {
        slide_at(ui, tr("Brightness##noise"), &mut f.noise, [0.0, 1.0], 0.0, "%", None);
        slide_at(ui, tr("Color"), &mut f.color, [0.0, 1.0], 0.0, "%", None);
        if e.zoom.is_none() {
            note(ui, tr("Sharpness and noise are best judged at actual size, the Z key zooms in."));
        }
    }) {
        (f.noise, f.color) = (0.0, 0.0);
    }
    if section(ui, tr("Film grain"), f.grain != 0.0, |ui| {
        slide_at(ui, tr("Amount"), &mut f.grain, [0.0, 1.0], 0.0, "%", None);
        ui.add_enabled_ui(f.grain > 0.0, |ui| slide_at(ui, tr("Grain size"), &mut f.size, [0.0, 1.0], plain.size, "%", None));
    }) {
        (f.grain, f.size) = (0.0, plain.size);
    }
}

fn shape_tab(ui: &mut Ui, e: &mut Editor) {
    let s = &e.look.shape;
    let dirty = s.crop != WHOLE || s.angle != 0.0;
    if section(ui, tr("Crop"), dirty, |ui| {
        ui.horizontal(|ui| {
            let on = e.tool == Tool::Crop;
            let t = if on { tr("Done (Enter)") } else { tr("Crop##verb") };
            if ui.add(egui::Button::new(t).selected(on)).clicked() {
                e.take(if on { Tool::Hand } else { Tool::Crop });
            }
            let was = e.ratio;
            egui::ComboBox::from_id_salt("ratio").selected_text(tr(RATIOS[e.ratio].0)).width(96.0).show_ui(ui, |ui| {
                for (i, (name, _)) in RATIOS.iter().enumerate() {
                    ui.selectable_value(&mut e.ratio, i, tr(name));
                }
            });
            if was != e.ratio {
                if e.tool != Tool::Crop {
                    e.take(Tool::Crop);
                }
                e.crop_to_ratio();
            }
        });
        if ui.button(tr("Suggest a crop")).on_hover_text(tr("Finds what the photo is about and keeps people whole")).clicked() {
            e.suggest_crop();
        }
        ui.add_space(3.0);
        let mut angle = e.look.shape.angle;
        slide(ui, tr("Horizon"), &mut angle, [-45.0, 45.0], "°", None);
        if angle != e.look.shape.angle
            && let Some(p) = &e.photo
        {
            e.look.shape = e.look.shape.straighten(angle, &e.wish, p.plain());
        }
    }) {
        e.whole_photo();
    }
    section(ui, tr("Rotation"), false, |ui| {
        ui.horizontal(|ui| {
            for (icon, tip, by) in [
                (Icon::TurnLeft, tr("Rotate left"), 8),
                (Icon::TurnRight, tr("Rotate right"), 6),
                (Icon::FlipSide, tr("Flip horizontally"), 2),
                (Icon::FlipUp, tr("Flip vertically"), 4),
            ] {
                if icon_button(ui, icon, tip, false, true).clicked() {
                    e.orient(by);
                }
            }
        });
    });
    let plain = edit::Shape::default();
    let s = &mut e.look.shape;
    let dirty = s.persp_h != 0.0 || s.persp_v != 0.0 || s.distortion != 0.0 || s.rotate != 0.0 || s.scale != 1.0;
    let mut auto = false;
    if section(ui, tr("Perspective and lens"), dirty, |ui| {
        auto = ui.button(tr("Straighten by the lines")).on_hover_text(tr("Leaning buildings and walls stand up straight")).clicked();
        ui.add_space(3.0);
        slider(ui, tr("Horizontal"), &mut s.persp_h);
        slider(ui, tr("Vertical"), &mut s.persp_v);
        slide(ui, tr("Tilt"), &mut s.rotate, [-10.0, 10.0], "°", None);
        slider(ui, tr("Distortion"), &mut s.distortion);
        slide_at(ui, tr("Enlarge"), &mut s.scale, [0.5, 1.5], 1.0, "%", None);
    }) {
        (s.persp_h, s.persp_v, s.distortion, s.rotate, s.scale, s.shift) = (0.0, 0.0, 0.0, 0.0, plain.scale, plain.shift);
    }
    if auto {
        e.upright();
    }
}

/// The offer to download the better fill and how the download goes.
fn better_fill(ui: &mut Ui, e: &mut Editor) {
    match model::ended() {
        Some(Ok(true)) => {
            e.modernize();
            e.news = Some(tr("The better fill is ready").into());
        }
        Some(Err(why)) => e.news = Some(why),
        _ => {}
    }
    ui.add_space(4.0);
    if let Some(j) = model::job() {
        let share = j.share();
        note(ui, &if share < 1.0 {
            trf("Downloading the better fill: {}{}", &[&(share * 100.0).floor(), &lang::percent()])
        } else {
            tr("Preparing the better fill for this Mac…").to_owned()
        });
        ui.add(egui::ProgressBar::new(share).desired_height(8.0).fill(ACCENT));
        if ui.small_button(tr("Stop")).clicked() {
            j.stop();
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    } else if model::ready() {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(tr("Better fill is on")).size(12.0).color(WEAK));
            let tip = trf("Frees up {} MB. What is already filled stays.", &[&model::MEGABYTES]);
            if ui.small_button(tr("Delete it")).on_hover_text(tip).clicked() {
                model::remove();
            }
        });
    } else {
        note(ui, &trf(
            "The better fill continues lines and textures, so larger things disappear cleanly too. It is downloaded once ({} MB) and then works without the internet, photos never leave your Mac.",
            &[&model::MEGABYTES],
        ));
        if ui.button(tr("Download the better fill")).clicked() {
            model::download(ui.ctx());
        }
    }
    ui.add_space(4.0);
}

/// Asks for a name in place; the second value says that it was confirmed.
fn name_field(ui: &mut Ui, e: &mut Editor, preset: bool) -> Option<String> {
    let (_, text) = e.naming.as_mut().filter(|n| n.0 == preset)?;
    let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY).hint_text(tr("Name")));
    if !r.has_focus() && !r.lost_focus() {
        r.request_focus();
    }
    let (mut go, mut stop) = (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)), false);
    ui.horizontal(|ui| {
        go |= ui.button(tr("Save")).clicked();
        stop = ui.button(tr("Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    let out = text.trim().to_owned();
    if stop || go {
        e.naming = None;
    }
    (go && !out.is_empty()).then_some(out)
}

/// New files are looked for after the folder was opened.
fn open_presets() {
    if let Some(d) = presets::folder() {
        let _ = std::process::Command::new("open").arg(d).spawn();
    }
    presets::refresh();
    film::refresh();
}

/// Presets, versions and history: whole looks that go on the photo with one click. Hovering shows them.
fn looks_tab(ui: &mut Ui, e: &mut Editor) {
    e.want_past();
    let raw = e.is_raw();
    let mut peek = None;
    let mut wear = None;
    section(ui, tr("Presets"), false, |ui| {
        let ctx = ui.ctx().clone();
        let all = presets::all(move || ctx.request_repaint());
        let id = Id::unique("preset-search");
        let mut find: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        if all.len() > 12 {
            ui.add(egui::TextEdit::singleline(&mut find).desired_width(f32::INFINITY).hint_text(tr("Search")));
            ui.data_mut(|d| d.insert_temp(id, find.clone()));
            ui.add_space(3.0);
        } else {
            find.clear();
        }
        let find = find.to_lowercase();
        let mut theirs = false;
        for (n, p) in all.iter().enumerate().filter(|(_, p)| p.name.to_lowercase().contains(&find)).take(200) {
            if !p.own && !std::mem::replace(&mut theirs, true) {
                ui.add_space(4.0);
                note(ui, tr("From Lightroom"));
            }
            let (r, _) = layer_row(ui, n, Icon::Color, &p.name, false, None);
            if r.hovered() {
                peek = Some(p.onto(&e.look, raw));
            }
            if r.clicked() {
                wear = Some(p.onto(&e.look, raw));
            }
            if p.own {
                r.context_menu(|ui| {
                    if ui.button(tr("Move to Trash")).clicked() {
                        crate::mac::trash(&p.file);
                        presets::refresh();
                        ui.close();
                    }
                });
            }
        }
        if all.is_empty() {
            note(ui, tr("Save how this photo looks and put it on others with one click. Presets from Lightroom work too, drop their .xmp files into the folder."));
        }
        ui.add_space(3.0);
        if let Some(name) = name_field(ui, e, true) {
            e.news = Some(match presets::save(&name, &e.look, raw) {
                Ok(()) => trf("Preset {} saved", &[&name]),
                Err(t) => t,
            });
        } else if e.naming.is_none() {
            ui.horizontal(|ui| {
                let plain = crate::actions::portable(&e.look) == Look::default();
                if ui.add_enabled(!plain, egui::Button::new(tr("+ Save as preset"))).clicked() {
                    e.naming = Some((true, String::new()));
                }
                if ui.button(tr("Folder")).on_hover_text(tr("Show the folder with presets in Finder")).clicked() {
                    open_presets();
                }
            });
        }
    });
    let dirty = e.look.film.is_some();
    if section(ui, tr("Film looks"), dirty, |ui| {
        let ctx = ui.ctx().clone();
        let all = film::all(move || ctx.request_repaint());
        let now = e.look.film.clone();
        if let Some(f) = &mut e.look.film {
            slide_at(ui, tr("Amount"), &mut f.strength, [0.0, 1.0], 1.0, "%", None);
            match film::table(&f.name) {
                Err(Bad::Missing) => note(ui, &trf("The file of the look {} is not in the folder.", &[&f.name])),
                Err(Bad::Broken) => note(ui, tr("The file of this look can't be read.")),
                Err(Bad::Log) => note(ui, tr("This look is made for a video recording Blesk doesn't know. For photos, choose a version for Rec. 709 or sRGB.")),
                Ok(_) => {}
            }
        }
        egui::ScrollArea::vertical().id_salt("films").max_height(300.0).show(ui, |ui| {
            for (n, name) in all.iter().enumerate() {
                let on = now.as_ref().is_some_and(|f| f.name == *name);
                let (r, _) = layer_row(ui, n, Icon::Color, name, on, None);
                if !on && r.hovered() {
                    peek = Some(Look { film: Some(Film { name: name.clone(), strength: 1.0 }), ..e.look.clone() });
                }
                if r.clicked() {
                    wear = Some(Look { film: (!on).then(|| Film { name: name.clone(), strength: 1.0 }), ..e.look.clone() });
                }
            }
        });
        if all.is_empty() {
            note(ui, tr("Put .cube files into the folder with presets, for example film looks from the internet or film simulations from Fujifilm."));
        }
        ui.add_space(3.0);
        if ui.button(tr("Folder")).on_hover_text(tr("Show the folder with presets in Finder")).clicked() {
            open_presets();
        }
    }) {
        e.look.film = None;
    }
    section(ui, tr("Versions"), false, |ui| {
        let mut remove = None;
        let mut replace = None;
        for (n, v) in e.versions.iter().enumerate() {
            let (r, _) = layer_row(ui, n, Icon::Copy, &v.name, v.look == e.look, None);
            if r.hovered() {
                peek = Some(v.look.clone());
            }
            if r.clicked() {
                wear = Some(v.look.clone());
            }
            r.context_menu(|ui| {
                if ui.button(tr("Replace with the present look")).clicked() {
                    replace = Some(n);
                    ui.close();
                }
                if ui.button(tr("Remove")).clicked() {
                    remove = Some(n);
                    ui.close();
                }
            });
        }
        if e.versions.is_empty() {
            note(ui, tr("One photo can have several looks, for example in color and black and white. They are saved with the photo."));
        }
        if let Some(n) = remove {
            Arc::make_mut(&mut e.versions).remove(n);
        }
        if let Some(n) = replace {
            Arc::make_mut(&mut e.versions)[n].look = e.look.clone();
        }
        ui.add_space(3.0);
        if let Some(name) = name_field(ui, e, false) {
            let look = e.look.clone();
            Arc::make_mut(&mut e.versions).push(Version { name, look });
        } else if e.naming.is_none() && ui.button(tr("+ Save this version")).clicked() {
            e.naming = Some((false, trf("Version {}", &[&(e.versions.len() + 1)])));
        }
    });
    let mut go = None;
    section(ui, tr("History"), false, |ui| {
        let (steps, now) = e.steps();
        // Newest on top; what was undone is dimmed.
        for n in (0..steps.len()).rev().take(40) {
            let name = if n == 0 { tr("As opened") } else { crate::history::what(steps[n - 1], steps[n]) };
            let r = layer_row(ui, n, if n > now { Icon::Redo } else { Icon::Forward }, name, n == now, None).0;
            if n != now && r.hovered() {
                peek = Some(steps[n].clone());
            }
            if r.clicked() {
                go = Some(n);
            }
        }
        let saved = e.saved.as_deref().unwrap_or_default();
        if !saved.is_empty() {
            ui.add_space(4.0);
            note(ui, tr("Saved earlier"));
        }
        for (n, p) in saved.iter().enumerate() {
            let what = saved.get(n + 1).map_or(tr("Before edits"), |b| crate::history::what(&b.look, &p.look));
            let r = layer_row(ui, 1000 + n, Icon::Info, &format!("{} · {what}", kit::date(p.at)), false, None).0;
            if r.hovered() {
                peek = Some(p.look.clone());
            }
            if r.clicked() {
                wear = Some(p.look.clone());
            }
        }
    });
    if let Some(n) = go {
        e.go(n);
    } else if let Some(l) = wear {
        e.wear(l);
    } else if e.tool != Tool::Crop {
        e.peek = peek;
    }
}

fn fix_tab(ui: &mut Ui, e: &mut Editor) {
    let many = e.look.spots.len();
    if section(ui, tr("Remove from the photo"), many > 0, |ui| {
        note(ui, tr("Paint over what should disappear: a speck, a wire, a person. Blesk fills the place from its surroundings."));
        ui.add_space(4.0);
        let b = egui::Button::new(tr("Paint")).selected(e.tool == Tool::Remove);
        if ui.add(b).clicked() {
            e.take(if e.tool == Tool::Remove { Tool::Hand } else { Tool::Remove });
        }
        ui.add_space(3.0);
        if let Some(n) = choice(ui, &[tr("Brush"), tr("Whole object")], e.prefs.object as usize) {
            e.prefs.object = n == 1;
            if e.tool != Tool::Remove {
                e.take(Tool::Remove);
            }
        }
        if e.prefs.object {
            note(ui, tr("Click a thing or a person, Blesk finds its outline by itself."));
        } else {
            size(ui, &mut e.prefs.fix);
        }
        better_fill(ui, e);
        note(ui, &match many {
            0 => tr("Nothing has been removed yet.").to_owned(),
            n => trf(
                "Done: {}. The small circle on the photo selects a spot, the ⌫ key puts it back.",
                &[&lang::count(n, "spot|spots")],
            ),
        });
    }) {
        e.look.spots = Arc::default();
        e.spot = None;
    }
    let Some(i) = e.spot else { return };
    let Some(s) = e.look.spots.get(i).cloned() else { return };
    let mut remove = false;
    section(ui, tr("Selected spot"), false, |ui| {
        if s.kind == retouch::Kind::Other || s.foreign {
            note(ui, tr("Lightroom removed this spot. Only Lightroom has its replacement, Blesk filled it in its own way or doesn't show it."));
        }
        let kinds = [retouch::Kind::Smart, retouch::Kind::Heal, retouch::Kind::Clone];
        if let Some(now) = kinds.iter().position(|k| *k == s.kind).filter(|_| !s.foreign) {
            if let Some(k) = choice(ui, &[tr("Auto"), tr("From source"), tr("Clone")], now) {
                Arc::make_mut(&mut e.look.spots)[i].kind = kinds[k];
            }
            if now > 0 {
                note(ui, tr("The second circle on the photo is the source, drag it to where the replacement should come from."));
            }
            let mut power = s.opacity;
            slide_at(ui, tr("Amount"), &mut power, [0.0, 1.0], 1.0, "%", None);
            if power != s.opacity {
                Arc::make_mut(&mut e.look.spots)[i].opacity = power;
            }
        }
        if s.kind == retouch::Kind::Smart && !s.foreign {
            ui.add_space(3.0);
            if ui.button(tr("Try another fill")).clicked() {
                Arc::make_mut(&mut e.look.spots)[i].variant = s.another();
            }
            ui.horizontal(|ui| {
                for (label, keep) in [(tr("Move elsewhere"), false), (tr("Duplicate"), true)] {
                    if ui.add(egui::Button::new(label).selected(e.carry == Some(keep))).clicked() {
                        if e.tool != Tool::Remove {
                            e.take(Tool::Remove);
                            e.spot = Some(i);
                        }
                        e.carry = if e.carry == Some(keep) { None } else { Some(keep) };
                    }
                }
            });
        }
        ui.add_space(3.0);
        remove = ui.button(tr("Put the original back (⌫)")).clicked();
    });
    if remove {
        e.remove_spot(i);
    }
}

// ---------------------------------------------------------------- photo strip

impl App {
    /// Vertical strip of the other photos; a click goes to another one and editing stays open.
    pub fn edit_strip(&mut self, ui: &mut Ui, r: Rect, index: usize) -> Option<isize> {
        const CELL: f32 = 78.0;
        ui.painter().rect_filled(r, 0.0, PANEL);
        ui.painter().line_segment([r.left_top(), r.left_bottom()], Stroke::new(1.0, LINE));
        let mut kid = ui.new_child(UiBuilder::new().id_salt("edit-strip").max_rect(r.shrink2(vec2(6.0, 6.0))));
        kid.spacing_mut().item_spacing.y = 0.0;
        let id = Id::unique("edit-strip-at");
        let was: Option<usize> = kid.data(|d| d.get_temp(id));
        let mut area = ScrollArea::vertical().id_salt("edit-strip").auto_shrink([false, false]);
        if was != Some(index) {
            area = area.vertical_scroll_offset(((index as f32 + 0.5) * CELL - r.height() * 0.5).max(0.0));
            kid.data_mut(|d| d.insert_temp(id, index));
        }
        let mut out = None;
        let total = self.view.len();
        area.show_rows(&mut kid, CELL, total, |ui, rows| {
            let mut list = Vec::new();
            for i in rows {
                let (c, resp) = ui.allocate_exact_size(vec2(ui.available_width(), CELL), Sense::click());
                let Some(item) = self.view.get(i).cloned() else { continue };
                let box_ = c.shrink2(vec2(2.0, 3.0));
                if i == index || resp.hovered() {
                    ui.painter().rect_filled(box_, 2.0, if i == index { RAISED } else { HOVER });
                }
                let pic = self.paint_thumb(ui.painter(), box_.shrink(4.0), &item, Tier::Normal);
                kit::star_tag(ui.painter(), pic.left_bottom() + vec2(2.0, -2.0), self.ratings.get(&item), 9.0);
                if i == index {
                    ui.painter().rect_stroke(box_, 2.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
                }
                if resp.clicked() && i != index {
                    out = Some(i as isize - index as isize);
                }
                list.push((item, Tier::Normal));
            }
            self.thumbs.want(list.into_iter());
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_people_write_them() {
        let n = Number { now: 0.0, range: [-5.0, 5.0], digits: 2, sign: true, unit: "" };
        assert_eq!((n.text(1.5), n.text(-0.25), n.text(0.0)), ("+1.50".into(), "−0.25".into(), "0.00".into()));
        assert_eq!(Number::parse("−0,25"), Some(-0.25));
        assert_eq!(Number::parse(" 5500 K"), Some(5500.0));
        assert_eq!((Number::parse("+12 %"), Number::parse("12%")), (Some(12.0), Some(12.0)));
        assert_eq!(Number::parse("0.25"), Some(0.25));
        assert_eq!(Number::parse("abc"), None);
    }

    #[test]
    fn light_edges_keep_their_softness() {
        let mut v = READY[2];
        let soft = softness(&v, 1);
        assert!((soft - 0.25).abs() < 1e-6, "at the very end the softness of the other edge counts");
        move_edge(&mut v, 1, 0.9, soft);
        assert_eq!(v, [0.55, 0.8, 0.9, 1.0]);
        move_edge(&mut v, 0, 0.95, 0.25);
        assert!(v[1] == 0.9 && v[0] <= v[1] && v[1] <= v[2], "the edges do not cross");
        move_edge(&mut v, 0, -1.0, 0.25);
        assert_eq!(&v[..2], [0.0, 0.0]);
        assert_eq!(Kind::Light.start(), Area::Light(READY[2]));
    }

    #[test]
    fn shares_as_people_read_them() {
        assert_eq!([0.0, 0.0004, 0.0123, 0.5].map(percent), ["0%", "< 0.1%", "1.2%", "50%"]);
    }

    #[test]
    fn curve_points() {
        let mut p = vec![[0.0, 0.0], [1.0, 1.0]];
        let i = grab(&mut p, [0.5, 0.6], [0.03, 0.03]).unwrap();
        assert_eq!((i, p.len()), (1, 3));
        assert_eq!(grab(&mut p, [0.51, 0.59], [0.03, 0.03]), Some(1), "a close point gets grabbed, no new one is made");
        move_point(&mut p, 1, [2.0, 0.7]);
        assert!(p[1][0] <= 0.981 && p[1][0] > 0.97 && Spline::new(&p).is_some());
        move_point(&mut p, 0, [0.1, -1.0]);
        assert!((p[0][0] - 0.1).abs() < 0.01 && p[0][1] == 0.0);
    }
}
