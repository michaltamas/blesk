//! The map in the browser: pins where the photos were taken; the list below shows those from the visible part.

use crate::app::App;
use crate::decode::Meta;
use crate::kit::{BG, WEAK};
use crate::lang::{self, tr};
use crate::native;
use crate::scan::Item;
use eframe::egui::{self, Align2, Frame, Panel, Sense};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Pins next to each other join when they are closer than this part of the visible width.
const NEAR: f64 = 1.0 / 14.0;
const MOST: usize = 400;

pub struct View {
    map: Option<native::Map>,
    /// Photos of each pin.
    pins: Vec<Vec<u64>>,
    /// For what the pins were made: visible width and number of photos with a place.
    made: (f64, usize),
    /// Middle and size of the visible part, and since when it has not moved.
    seen: [f64; 4],
    since: Instant,
    /// What the list below was filtered by.
    used: Option<Seen>,
    /// The first look at all places has been set.
    aimed: bool,
}

#[derive(Clone, PartialEq)]
enum Seen {
    Part([f64; 4]),
    Pin(HashSet<u64>),
}

/// Joins photos into pins; `cell` is the size of a square in degrees.
fn gather(all: &[(u64, [f32; 2])], cell: f64) -> Vec<([f32; 2], Vec<u64>)> {
    let mut groups: HashMap<(i64, i64), Vec<(u64, [f32; 2])>> = HashMap::new();
    for (id, p) in all {
        // Degrees of longitude get narrower towards the poles.
        let k = |v: f32, c: f64| (v as f64 / c).floor() as i64;
        groups.entry((k(p[0], cell * 0.7), k(p[1], cell))).or_default().push((*id, *p));
    }
    let mut out: Vec<_> = groups
        .into_values()
        .map(|g| {
            let n = g.len() as f32;
            let mid = [0, 1].map(|k| g.iter().map(|x| x.1[k]).sum::<f32>() / n);
            (mid, g.into_iter().map(|x| x.0).collect::<Vec<_>>())
        })
        .collect();
    out.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)));
    out
}

fn inside([lat, lon]: [f32; 2], [a, b, h, w]: [f64; 4]) -> bool {
    // The map may go around the world over the date line.
    let across = (lon as f64 - b + 540.0).rem_euclid(360.0) - 180.0;
    (lat as f64 - a).abs() <= h / 2.0 && across.abs() <= w / 2.0
}

/// The part of the map with all the places and some room around.
fn around(all: &[(u64, [f32; 2])]) -> Option<[f64; 4]> {
    let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (_, p) in all {
        for k in 0..2 {
            r[k] = r[k].min(p[k] as f64);
            r[k + 2] = r[k + 2].max(p[k] as f64);
        }
    }
    let wide = |a: f64, b: f64| ((b - a) * 1.6).max(0.01);
    (!all.is_empty()).then(|| [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0, wide(r[0], r[2]), wide(r[1], r[3])])
}

impl View {
    pub fn hide(&mut self) {
        if let Some(m) = &mut self.map {
            m.place(None);
        }
    }

    /// Does the photo belong to what is chosen on the map?
    pub fn holds(&self, i: &Item, meta: &HashMap<u64, Meta>) -> bool {
        match &self.used {
            None => true,
            Some(Seen::Pin(ids)) => ids.contains(&i.id),
            Some(Seen::Part(r)) => place(i.id, meta).is_some_and(|p| inside(p, *r)),
        }
    }
}

fn place(id: u64, meta: &HashMap<u64, Meta>) -> Option<[f32; 2]> {
    meta.get(&id)?.more.as_ref()?.place
}

impl App {
    pub fn toggle_map(&mut self) {
        self.map = match self.map.take() {
            Some(_) => None,
            None => Some(View {
                map: if cfg!(test) { None } else { native::Map::new() },
                pins: Vec::new(),
                made: (0.0, 0),
                seen: [0.0; 4],
                since: Instant::now(),
                used: None,
                aimed: false,
            }),
        };
        self.refresh();
    }

    /// The upper part of the browser with the map.
    pub fn map_panel(&mut self, ui: &mut egui::Ui) {
        let Some(mut v) = self.map.take() else { return };
        let ctx = ui.ctx().clone();
        let busy = self.asking() || egui::Popup::is_any_open(&ctx);
        let all: Vec<(u64, [f32; 2])> = self.items.iter().filter_map(|i| Some((i.id, place(i.id, &self.meta)?))).collect();
        let high = ui.available_height();
        let shown = Panel::top("map").resizable(true).default_size(high * 0.55).size_range(140.0..=(high - 120.0).max(141.0)).frame(Frame::new().fill(BG));
        let r = shown
            .show(ui, |ui| {
                let r = ui.available_rect_before_wrap();
                ui.allocate_rect(r, Sense::hover());
                r
            })
            .inner;
        // The edge that changes the height stays free for the mouse.
        let room = r.with_max_y(r.bottom() - 5.0);
        let Some(m) = &mut v.map else {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, tr("The map isn't available on this Mac"), crate::kit::font(14.0), WEAK);
            self.map = Some(v);
            return;
        };
        if all.is_empty() {
            m.place(None);
            let t = if self.indexing() { tr("Reading photo details…") } else { tr("No photo in this folder says where it was taken") };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t, crate::kit::font(14.0), WEAK);
            self.map = Some(v);
            return;
        }
        m.place((!busy).then_some(room));
        if !v.aimed && !self.indexing() {
            v.aimed = true;
            if let Some(to) = around(&all) {
                m.show(to, false);
            }
        }
        let seen = m.region();
        if seen != v.seen {
            (v.seen, v.since) = (seen, Instant::now());
        }
        let calm = v.since.elapsed() > Duration::from_millis(250);
        let (width, count) = v.made;
        if count != all.len() || (calm && !(0.77..1.3).contains(&(seen[3] / width.max(1e-9)))) {
            v.made = (seen[3], all.len());
            let groups = gather(&all, (seen[3] * NEAR).max(1e-5));
            let names: Vec<_> = groups.iter().take(MOST).map(|g| (g.0, lang::count(g.1.len(), "photo|photos"))).collect();
            m.set_pins(&names);
            v.pins = groups.into_iter().take(MOST).map(|g| g.1).collect();
        }
        let now = match m.chosen().and_then(|n| v.pins.get(n)) {
            Some(ids) => Seen::Pin(ids.iter().copied().collect()),
            None => Seen::Part(seen),
        };
        let changed = v.aimed && calm && v.used.as_ref() != Some(&now);
        if changed {
            v.used = Some(now);
        }
        self.map = Some(v);
        if changed {
            self.reset_scroll = true;
            self.refresh();
        }
        // The map moves by itself, nobody tells the window about it.
        ctx.request_repaint_after(Duration::from_millis(120));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_photos_share_a_pin() {
        let all = [(1, [48.1486, 17.1077]), (2, [48.1490, 17.1080]), (3, [49.2, 20.0])];
        let far = gather(&all, 0.5);
        assert_eq!(far.iter().map(|g| g.1.clone()).collect::<Vec<_>>(), [vec![1, 2], vec![3]]);
        assert_eq!(gather(&all, 0.0001).len(), 3);
    }

    #[test]
    fn visible_part() {
        assert!(inside([48.0, 17.0], [48.5, 17.5, 2.0, 2.0]) && !inside([48.0, 17.0], [48.5, 19.0, 2.0, 2.0]));
        // Over the date line.
        assert!(inside([0.0, -179.5], [0.0, 179.0, 10.0, 10.0]));
        let r = around(&[(1, [48.0, 17.0]), (2, [50.0, 21.0])]).unwrap();
        assert_eq!((r[0], r[1]), (49.0, 19.0));
        assert!(r[2] > 2.0 && r[3] > 4.0 && around(&[]).is_none());
    }
}
