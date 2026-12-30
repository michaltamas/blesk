//! Looks, icons and text formatting.

use crate::lang::{self, tr};
use crate::rating::Flag;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Event, FontData, FontDefinitions, FontFamily, FontId, Key,
    Painter,
    Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use std::sync::Arc;

// Neutral gray background, so that it does not influence how the colors of the photo are perceived.
pub const BG: Color32 = Color32::from_gray(29);
pub const PANEL: Color32 = Color32::from_gray(41);
pub const RAISED: Color32 = Color32::from_gray(62);
pub const HOVER: Color32 = Color32::from_gray(52);
pub const LINE: Color32 = Color32::from_gray(23);
pub const TEXT: Color32 = Color32::from_gray(214);
pub const WEAK: Color32 = Color32::from_gray(146);
pub const ACCENT: Color32 = Color32::from_rgb(243, 142, 44);
pub const KEPT: Color32 = Color32::from_rgb(96, 186, 104);
pub const REJECTED: Color32 = Color32::from_rgb(226, 84, 70);
/// Background of a photo that is part of a larger selection.
pub const PICKED: Color32 = Color32::from_rgb(92, 63, 32);
/// Red, yellow, green, blue and purple label.
pub const LABELS: [Color32; 5] = [
    Color32::from_rgb(222, 70, 62),
    Color32::from_rgb(236, 196, 60),
    Color32::from_rgb(92, 176, 92),
    Color32::from_rgb(74, 138, 222),
    Color32::from_rgb(158, 104, 208),
];
pub const FOLDER: Color32 = Color32::from_rgb(122, 142, 168);

pub fn setup(ctx: &egui::Context) {
    // The system font is read from the computer; if missing, the built-in one stays.
    if let Ok(data) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        let mut f = FontDefinitions::default();
        f.font_data.insert("system".into(), Arc::new(FontData::from_owned(data)));
        if let Some(list) = f.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "system".into());
        }
        ctx.set_fonts(f);
    }
    ctx.set_theme(egui::Theme::Dark);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = Color32::from_rgb(118, 72, 26);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        for (w, fill) in [
            (&mut v.widgets.inactive, RAISED),
            (&mut v.widgets.hovered, Color32::from_gray(74)),
            (&mut v.widgets.active, Color32::from_gray(84)),
            (&mut v.widgets.open, RAISED),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = CornerRadius::same(3);
            w.expansion = 0.0;
        }
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(9.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        for (style, font) in &mut s.text_styles {
            font.size = match style {
                egui::TextStyle::Small => 11.0,
                egui::TextStyle::Heading => 17.0,
                _ => 13.0,
            };
        }
    });
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Single-line text shortened to the width; returns the real width.
pub fn text_in(p: &Painter, rect: Rect, align: Align2, s: &str, size: f32, color: Color32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(1.0));
    let g = p.ctx().fonts_mut(|f| f.layout_job(job));
    let r = align.align_size_within_rect(g.size(), rect);
    let w = g.size().x;
    p.galley(r.min, g, color);
    w
}

/// Frame of a window over the photos, with room around what is in it.
pub fn dialog(ctx: &egui::Context, margin: f32) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style()).inner_margin(margin).corner_radius(10)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Back,
    Forward,
    Up,
    Grid,
    List,
    Ascending,
    Descending,
    Close,
    Info,
    Down,
    Undo,
    Redo,
    Reset,
    Hand,
    Crop,
    Brush,
    Eraser,
    Line,
    Round,
    Remove,
    Pipette,
    Compare,
    Mask,
    Copy,
    Paste,
    Export,
    Bin,
    Light,
    Color,
    Detail,
    TurnLeft,
    TurnRight,
    FlipSide,
    FlipUp,
    Gear,
    Pin,
    Person,
}

pub fn paint_icon(p: &Painter, r: Rect, icon: Icon, c: Color32) {
    let o = r.center();
    let st = Stroke::new(1.6, c);
    let at = |x: f32, y: f32| o + vec2(x, y);
    let line = |v: Vec<Pos2>| {
        p.add(Shape::line(v, st));
    };
    match icon {
        Icon::Back => line(vec![at(3.0, -5.5), at(-3.0, 0.0), at(3.0, 5.5)]),
        Icon::Forward => line(vec![at(-3.0, -5.5), at(3.0, 0.0), at(-3.0, 5.5)]),
        Icon::Up => {
            line(vec![at(-5.0, -0.5), at(0.0, -5.5), at(5.0, -0.5)]);
            line(vec![at(0.0, -5.0), at(0.0, 6.0)]);
        }
        Icon::Grid => {
            for (x, y) in [(-6.0, -6.0), (1.0, -6.0), (-6.0, 1.0), (1.0, 1.0)] {
                p.rect_filled(Rect::from_min_size(at(x, y), vec2(5.0, 5.0)), 1.0, c);
            }
        }
        Icon::List => {
            for y in [-5.0, 0.0, 5.0] {
                p.circle_filled(at(-5.5, y), 1.2, c);
                line(vec![at(-2.0, y), at(6.5, y)]);
            }
        }
        Icon::Ascending | Icon::Descending => {
            let k = if icon == Icon::Ascending { -1.0 } else { 1.0 };
            line(vec![at(-4.0, -6.0), at(-4.0, 6.0)]);
            line(vec![at(-7.0, k * 3.0), at(-4.0, k * 6.0), at(-1.0, k * 3.0)]);
            for (i, w) in [3.0, 5.0, 7.0].into_iter().enumerate() {
                let y = (i as f32 - 1.0) * 4.5 * -k;
                line(vec![at(1.5, y), at(1.5 + w, y)]);
            }
        }
        Icon::Close => {
            line(vec![at(-4.5, -4.5), at(4.5, 4.5)]);
            line(vec![at(4.5, -4.5), at(-4.5, 4.5)]);
        }
        Icon::Info => {
            p.circle_stroke(o, 7.0, st);
            line(vec![at(0.0, -0.5), at(0.0, 3.8)]);
            p.circle_filled(at(0.0, -3.2), 1.1, c);
        }
        Icon::Person => {
            p.circle_stroke(at(0.0, -3.4), 3.2, st);
            let arc = (0..=16).map(|i| {
                let (s, c) = (std::f32::consts::PI * (1.0 + i as f32 / 16.0)).sin_cos();
                at(c * 6.4, 7.0 + s * 5.6)
            });
            line(arc.chain([at(-6.4, 7.0)]).collect());
        }
        Icon::Pin => {
            let arc = (0..=20).map(|i| {
                let (s, c) = (std::f32::consts::PI * (0.85 + i as f32 * 0.065)).sin_cos();
                at(c * 5.2, s * 5.2 - 2.0)
            });
            line([at(0.0, 7.5)].into_iter().chain(arc).chain([at(0.0, 7.5)]).collect());
            p.circle_filled(at(0.0, -2.0), 1.7, c);
        }
        Icon::Gear => {
            p.circle_stroke(o, 4.6, st);
            for i in 0..8 {
                let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                line(vec![at(c * 5.0, s * 5.0), at(c * 7.6, s * 7.6)]);
            }
            p.circle_filled(o, 1.6, c);
        }
        Icon::Down => line(vec![at(-5.0, -2.5), at(0.0, 2.5), at(5.0, -2.5)]),
        Icon::Undo | Icon::Redo => {
            let k = if icon == Icon::Undo { 1.0 } else { -1.0 };
            line(vec![at(-2.5 * k, -7.0), at(-6.5 * k, -3.0), at(-2.5 * k, 1.0)]);
            line(vec![at(-6.0 * k, -3.0), at(2.0 * k, -3.0), at(5.0 * k, -1.6), at(6.2 * k, 1.2), at(5.0 * k, 4.2), at(2.0 * k, 5.6), at(-2.0 * k, 5.6)]);
        }
        Icon::Reset | Icon::TurnLeft | Icon::TurnRight => {
            // Round arrow; turning right is its mirror image.
            let k = if icon == Icon::TurnRight { -1.0 } else { 1.0 };
            let arc = (0..=20).map(|i| {
                let a = (-125.0 + i as f32 * 14.5).to_radians();
                at(a.cos() * 6.0 * k, a.sin() * 6.0 + 0.5)
            });
            line(arc.collect());
            line(vec![at(-3.2 * k, -8.2), at(-3.6 * k, -4.0), at(0.6 * k, -3.6)]);
        }
        Icon::Hand => {
            line(vec![at(-4.5, -7.0), at(-4.5, 6.0), at(-1.2, 2.6), at(1.2, 7.4), at(3.4, 6.3), at(1.2, 1.8), at(5.8, 1.4), at(-4.5, -7.0)]);
        }
        Icon::Crop => {
            line(vec![at(-4.0, -7.5), at(-4.0, 4.0), at(7.5, 4.0)]);
            line(vec![at(-7.5, -4.0), at(4.0, -4.0), at(4.0, 7.5)]);
        }
        Icon::Brush => {
            line(vec![at(7.0, -7.0), at(-0.5, 1.5)]);
            line(vec![at(5.0, -7.4), at(-2.2, -0.2), at(0.9, 2.9), at(7.4, -5.0)]);
            p.add(Shape::convex_polygon(vec![at(-2.4, 0.6), at(0.2, 3.2), at(-1.6, 6.0), at(-7.0, 6.8), at(-4.8, 2.6)], c, Stroke::NONE));
        }
        Icon::Eraser => {
            line(vec![at(-6.8, 2.0), at(1.4, -6.2), at(6.8, -0.8), at(0.0, 6.0), at(-3.0, 6.0), at(-6.8, 2.0)]);
            line(vec![at(-2.9, -1.9), at(2.6, 3.4)]);
        }
        Icon::Line => {
            p.rect_stroke(Rect::from_center_size(o, vec2(14.0, 12.0)), 1.0, Stroke::new(1.3, c), StrokeKind::Middle);
            for (i, k) in [0.95f32, 0.6, 0.35, 0.15].into_iter().enumerate() {
                let y = -4.6 + i as f32 * 2.6;
                p.rect_filled(Rect::from_min_size(at(-6.0, y), vec2(12.0, 2.2)), 0.0, c.gamma_multiply(k));
            }
        }
        Icon::Round => {
            for (r, k) in [(7.0, 0.25), (4.8, 0.45), (2.6, 1.0)] {
                p.circle_filled(o, r, c.gamma_multiply(k));
            }
            p.circle_stroke(o, 7.0, Stroke::new(1.2, c));
        }
        Icon::Remove => {
            // Plaster with a spark: a place that heals by itself.
            let turn = |x: f32, y: f32| at((x - y) * 0.707 - 1.0, (x + y) * 0.707 + 1.0);
            line(vec![turn(-7.0, -3.0), turn(7.0, -3.0), turn(7.0, 3.0), turn(-7.0, 3.0), turn(-7.0, -3.0)]);
            for (x, y) in [(-1.3, -1.0), (1.3, -1.0), (-1.3, 1.2), (1.3, 1.2)] {
                p.circle_filled(turn(x, y), 0.9, c);
            }
            line(vec![at(5.5, -8.0), at(5.5, -3.0)]);
            line(vec![at(3.0, -5.5), at(8.0, -5.5)]);
        }
        Icon::Pipette => {
            line(vec![at(1.0, -2.8), at(-5.6, 3.8), at(-6.8, 6.8), at(-3.8, 5.6), at(2.8, -1.0)]);
            line(vec![at(-0.8, -4.2), at(4.2, 0.8)]);
            p.line_segment([at(2.6, -2.6), at(5.6, -5.6)], Stroke::new(4.2, c));
        }
        Icon::Compare => {
            let r = Rect::from_center_size(o, vec2(15.0, 12.0));
            p.rect_stroke(r, 1.0, Stroke::new(1.4, c), StrokeKind::Middle);
            p.rect_filled(r.with_max_x(o.x), 0.0, c);
        }
        Icon::Mask => {
            let r = Rect::from_center_size(o, vec2(15.0, 12.0));
            p.rect_stroke(r, 1.0, Stroke::new(1.4, c), StrokeKind::Middle);
            p.circle_filled(o, 3.8, c);
        }
        Icon::Copy | Icon::Paste => {
            let (a, b) = (Rect::from_min_size(at(-7.0, -7.0), vec2(9.0, 9.0)), Rect::from_min_size(at(-2.5, -2.5), vec2(9.5, 9.5)));
            p.rect_stroke(a, 1.0, Stroke::new(1.4, c), StrokeKind::Middle);
            if icon == Icon::Copy {
                p.rect(b, 1.0, PANEL, Stroke::new(1.4, c), StrokeKind::Middle);
            } else {
                p.rect_filled(b, 1.0, c);
            }
        }
        Icon::Export => {
            line(vec![at(-3.0, -2.0), at(-6.0, -2.0), at(-6.0, 7.0), at(6.0, 7.0), at(6.0, -2.0), at(3.0, -2.0)]);
            line(vec![at(0.0, 3.5), at(0.0, -7.0)]);
            line(vec![at(-3.2, -4.0), at(0.0, -7.2), at(3.2, -4.0)]);
        }
        Icon::Bin => {
            line(vec![at(-6.0, -4.5), at(6.0, -4.5)]);
            line(vec![at(-2.2, -4.5), at(-2.2, -6.8), at(2.2, -6.8), at(2.2, -4.5)]);
            line(vec![at(-4.6, -4.5), at(-3.8, 6.8), at(3.8, 6.8), at(4.6, -4.5)]);
        }
        Icon::Light => {
            p.circle_stroke(o, 3.4, st);
            for i in 0..8 {
                let d = Vec2::angled(i as f32 * std::f32::consts::TAU / 8.0);
                line(vec![o + d * 5.6, o + d * 8.0]);
            }
        }
        Icon::Color => {
            for (i, k) in [(0, 1.0f32), (1, 0.6), (2, 0.35)] {
                let d = Vec2::angled((-90.0 + i as f32 * 120.0f32).to_radians());
                p.circle_filled(o + d * 3.2 + vec2(0.0, 0.8), 4.2, c.gamma_multiply(k));
                p.circle_stroke(o + d * 3.2 + vec2(0.0, 0.8), 4.2, Stroke::new(1.0, c));
            }
        }
        Icon::Detail => {
            p.circle_stroke(at(-1.5, -1.5), 5.2, st);
            line(vec![at(2.4, 2.4), at(7.0, 7.0)]);
        }
        Icon::FlipSide | Icon::FlipUp => {
            let f = |x: f32, y: f32| if icon == Icon::FlipSide { at(x, y) } else { at(y, x) };
            line(vec![f(0.0, -7.5), f(0.0, 7.5)]);
            line(vec![f(-2.5, -5.0), f(-2.5, 5.0), f(-7.5, 5.0), f(-2.5, -5.0)]);
            p.add(Shape::convex_polygon(vec![f(2.5, -5.0), f(2.5, 5.0), f(7.5, 5.0)], c, Stroke::NONE));
        }
    }
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str, on: bool, enabled: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    let fill = match (on, enabled && resp.hovered()) {
        (true, _) => RAISED,
        (false, true) => HOVER,
        _ => Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(r, 5.0, fill);
    let c = match (enabled, on) {
        (false, _) => Color32::from_gray(82),
        (true, true) => ACCENT,
        _ => TEXT,
    };
    paint_icon(ui.painter(), r, icon, c);
    resp
}

pub fn paint_star(p: &Painter, o: Pos2, size: f32, c: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(o, c);
    let edge: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
            o + Vec2::angled(a) * size * if i % 2 == 0 { 0.5 } else { 0.21 }
        })
        .collect();
    for (i, q) in edge.iter().enumerate() {
        mesh.colored_vertex(*q, c);
        mesh.add_triangle(0, i as u32 + 1, (i as u32 + 1) % 10 + 1);
    }
    p.add(mesh);
    // A thin outline smooths the edges.
    p.add(Shape::closed_line(edge, Stroke::new(size * 0.06, c)));
}

/// Stars of the photo in a row from the left; an unrated photo has nothing.
pub fn paint_stars(p: &Painter, left: Pos2, n: u8, size: f32) {
    for i in 0..n {
        paint_star(p, left + vec2((i as f32 + 0.5) * size, 0.0), size * 0.92, ACCENT);
    }
}

/// Stars on a dark label in the lower left corner of the thumbnail.
pub fn star_tag(p: &Painter, corner: Pos2, n: u8, size: f32) {
    if n > 0 {
        let b = Rect::from_min_max(
            corner - vec2(0.0, size + 5.0),
            corner + vec2(size * n as f32 + 6.0, 0.0),
        );
        p.rect_filled(b, 3.0, Color32::from_black_alpha(165));
        paint_stars(p, b.left_center() + vec2(3.0, 0.0), n, size);
    }
}

/// A tick or a cross in a circle.
fn paint_flag(p: &Painter, c: Pos2, size: f32, f: Flag) {
    let r = size * 0.5;
    let (color, line) = match f {
        Flag::None => return,
        Flag::Kept => (KEPT, vec![vec2(-0.42, 0.02), vec2(-0.12, 0.32), vec2(0.42, -0.3)]),
        Flag::Rejected => (REJECTED, vec![vec2(-0.33, -0.33), vec2(0.33, 0.33)]),
    };
    p.circle_filled(c, r, color);
    let s = Stroke::new((size * 0.13).max(1.2), Color32::WHITE);
    p.add(Shape::line(line.into_iter().map(|v| c + v * r).collect(), s));
    if f == Flag::Rejected {
        p.line_segment([c + vec2(0.33, -0.33) * r, c + vec2(-0.33, 0.33) * r], s);
    }
}

/// The decision in the upper left corner of the thumbnail; a rejected photo is dimmed too.
pub fn flag_tag(p: &Painter, pic: Rect, f: Flag, size: f32) {
    if f == Flag::Rejected {
        p.rect_filled(pic, 0.0, Color32::from_black_alpha(150));
    }
    paint_flag(p, pic.left_top() + Vec2::splat(size * 0.5 + 4.0), size, f);
}

/// The decision in a line of text.
pub fn flag_mark(ui: &mut Ui, f: Flag) {
    if f != Flag::None {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
        paint_flag(ui.painter(), r.center(), 16.0, f);
    }
}

pub fn label_color(n: u8) -> Option<Color32> {
    LABELS.get(usize::from(n).checked_sub(1)?).copied()
}

/// The label as a strip under the picture.
pub fn label_strip(p: &Painter, pic: Rect, n: u8, height: f32) {
    if let Some(c) = label_color(n) {
        p.rect_filled(Rect::from_min_max(pic.left_bottom(), pic.right_bottom() + vec2(0.0, height)), 0.0, c);
    }
}

/// Five color dots; a click on the current one takes the label away.
pub fn label_buttons(ui: &mut Ui, now: u8) -> Option<u8> {
    let (r, resp) = ui.allocate_exact_size(vec2(5.0 * 19.0, 24.0), Sense::click());
    let resp = resp.on_hover_text(tr("Color label (keys 6 to 9)"));
    let at = |q: Pos2| (((q.x - r.left()) / 19.0) as u8 + 1).min(5);
    let over = resp.hover_pos().map(at);
    for (i, color) in (1..=5u8).zip(LABELS) {
        let c = pos2(r.left() + (i as f32 - 0.5) * 19.0, r.center().y);
        ui.painter().circle_filled(c, if over == Some(i) { 7.0 } else { 5.5 }, color);
        if i == now {
            ui.painter().circle_stroke(c, 8.0, Stroke::new(1.6, Color32::WHITE));
        }
    }
    resp.interact_pointer_pos().filter(|_| resp.clicked()).map(at)
}

/// Five clickable stars; a click on the current value clears it.
pub fn star_buttons(ui: &mut Ui, now: u8) -> Option<u8> {
    let (r, resp) = ui.allocate_exact_size(vec2(5.0 * 19.0, 26.0), Sense::click());
    let resp = resp.on_hover_text(tr("Rating (keys 0 to 5)"));
    let at = |q: Pos2| (((q.x - r.left()) / 19.0) as u8 + 1).min(5);
    let over = resp.hover_pos().map(at);
    for i in 1..=5u8 {
        let c = match over {
            Some(h) if i <= h => ACCENT.gamma_multiply(0.75),
            None if i <= now => ACCENT,
            _ => Color32::from_gray(80),
        };
        paint_star(ui.painter(), pos2(r.left() + (i as f32 - 0.5) * 19.0, r.center().y), 16.0, c);
    }
    let n = resp.interact_pointer_pos().filter(|_| resp.clicked()).map(at)?;
    Some(if n == now { 0 } else { n })
}

fn digit(k: Key) -> Option<u8> {
    [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9]
        .iter()
        .position(|x| *x == k)
        .map(|n| n as u8)
}

/// Pressed digit 0 to 5. The position of the key decides, because on a Slovak keyboard
/// the top row without Shift types +ľščť; the number pad works too.
pub fn star_key(ctx: &egui::Context) -> Option<u8> {
    ctx.input(|i| i.events.iter().rev().find_map(star_event))
}

fn star_event(e: &Event) -> Option<u8> {
    number_event(e).filter(|n| *n <= 5)
}

/// Digits 6 to 9 are the red, yellow, green and blue label, the same as in Lightroom.
pub fn label_event(e: &Event) -> Option<u8> {
    number_event(e)?.checked_sub(5).filter(|n| *n > 0)
}

fn number_event(e: &Event) -> Option<u8> {
    match e {
        Event::Key { key, physical_key, pressed: true, repeat: false, modifiers }
            if !modifiers.command && !modifiers.ctrl && !modifiers.alt =>
        {
            physical_key.and_then(digit).or_else(|| digit(*key))
        }
        _ => None,
    }
}

pub fn paint_folder(p: &Painter, r: Rect, c: Color32) {
    let w = r.width().min(r.height() * 1.25);
    let size = vec2(w, w * 0.76);
    let b = Rect::from_center_size(r.center(), size);
    let round = (w * 0.07).clamp(1.0, 10.0);
    let tab = Rect::from_min_size(b.min, vec2(w * 0.44, size.y * 0.4));
    p.rect_filled(tab, round, c.gamma_multiply(0.75));
    let body = Rect::from_min_max(b.min + vec2(0.0, size.y * 0.15), b.max);
    p.rect_filled(body, round, c);
}

/// Fits a picture into a rectangle keeping its aspect ratio.
pub fn fit(size: Vec2, into: Rect) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return into;
    }
    let k = (into.width() / size.x).min(into.height() / size.y);
    Rect::from_center_size(into.center(), size * k)
}

pub const FULL_UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

pub fn paint_broken(p: &Painter, r: Rect) {
    let s = r.width().min(r.height()) * 0.36;
    let b = Rect::from_center_size(r.center(), vec2(s * 1.3, s));
    let st = Stroke::new(1.5, Color32::from_gray(95));
    p.rect_stroke(b, 3.0, st, StrokeKind::Middle);
    p.line_segment([b.left_bottom(), b.right_top()], st);
}

pub fn bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1000.0 && i < 4 {
        v /= 1000.0;
        i += 1;
    }
    let digits = usize::from(i >= 2 && v < 100.0);
    lang::decimal(format!("{v:.digits$} {}", U[i]))
}

/// Does the work for all items in a few threads; the results keep the order. Never call it from the window.
pub fn spread<T: Sync, R: Send>(all: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    // A photo in full size takes a lot of memory, so there are not as many threads as cores.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<std::sync::Mutex<Option<R>>> = all.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..all.len().min(3) {
            s.spawn(|| loop {
                let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(i) = all.get(n) else { return };
                let made = f(i);
                if let Ok(mut o) = out[n].lock() {
                    *o = Some(made);
                }
            });
        }
    });
    out.into_iter().filter_map(|o| o.into_inner().ok().flatten()).collect()
}

/// Local date and time from unix seconds.
pub fn date(secs: i64) -> String {
    local_time(secs).map_or_else(String::new, lang::date)
}

/// Year, month, day, hour and minute in local time.
pub fn local_time(secs: i64) -> Option<[u32; 5]> {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        v: [i32; 9],
        off: i64,
        zone: usize,
    }
    unsafe extern "C" {
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut t = Tm::default();
    // SAFETY: the structure matches `struct tm` in macOS.
    if secs == 0 || unsafe { localtime_r(&secs, &mut t).is_null() } {
        return None;
    }
    let [_, min, hour, day, mon, year, ..] = t.v;
    Some([year + 1900, mon + 1, day, hour, min].map(|x| x as u32))
}

/// Date from EXIF "2024:05:01 12:33:10" the way people write it.
pub fn exif_date(s: &str) -> String {
    let n: Vec<u32> = s.split([':', ' ']).filter_map(|x| x.parse().ok()).collect();
    match n[..] {
        [y, m, d, h, min, ..] => lang::date([y, m, d, h, min]),
        _ => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_keys_on_slovak_keyboard() {
        let press = |key, physical_key| {
            let modifiers = Default::default();
            star_event(&Event::Key { key, physical_key, pressed: true, repeat: false, modifiers })
        };
        // Top row: "+" is the key 1.
        assert_eq!(press(Key::Plus, Some(Key::Num1)), Some(1));
        assert_eq!(press(Key::Num5, Some(Key::Num5)), Some(5));
        assert_eq!(press(Key::Num3, None), Some(3));
        assert_eq!(press(Key::Num7, Some(Key::Num7)), None);
        assert_eq!(press(Key::Plus, None), None);
    }

    #[test]
    fn formats() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(85_554_176), "85.6 MB");
        assert_eq!(exif_date("2024:05:01 12:03:10"), "1 May 2024 12:03");
        assert!(!date(1_700_000_000).is_empty());
    }
}
