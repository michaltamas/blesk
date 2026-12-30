//! Full screen photo editing: state, background computation and saving in the Lightroom format.
//! The area with the photo is in `stage`, the panel with tools in `panel`.

use crate::lang::{mark, tr, trf};
use crate::actions::{self, First};
use crate::app::App;
use crate::color::{self, Swatch};
use crate::decode;
use crate::detail::{self, Fine};
use crate::sky;
use crate::upright;
use crate::film::{self, Match};
use crate::edit::{self, Base, Facts, Look, Shape, Show, WHOLE};
use crate::kit;
use crate::mac::Pixels;
use crate::mask::{Area, Local, Part, Sliders, Stroke as Paint};
use crate::model;
use crate::retouch::{self, Spot};
use crate::scan::Item;
use crate::frame::{self, Subject};
use crate::history::Past;
use crate::select::{Answer, Click, Selector};
use crate::settings::{self, Change, Version};
use crate::{panel, stage};
use eframe::egui::{self, ColorImage, Id, Key, Rect, TextureHandle, TextureOptions, Vec2, pos2};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

const LEFT: f32 = 306.0;
const RIGHT: f32 = 116.0;
const TOP: f32 = 42.0;
/// While a slider is dragged a reduced photo is computed, then a sharp one right away.
const QUICK: usize = 1500;
/// The graphics card does not take more points per side in one picture.
const BIGGEST: u32 = 8192;
const STEPS: usize = 200;

pub type Hist = [[f32; 128]; 4];

struct Ready {
    /// The part the picture covers; `None` is the whole photo.
    part: Option<[f32; 4]>,
    after: Pixels,
    before: Option<Pixels>,
    look: Look,
    /// Is a mask or a color marked on the picture?
    marked: bool,
    sharp: bool,
    hist: Option<(Box<Hist>, [f32; 2])>,
    /// Marked overexposure and pure black.
    lost: Option<Pixels>,
    /// Which job it belongs to.
    job: u64,
}

enum Msg {
    /// States saved in earlier sessions.
    Past(Vec<Past>),
    Opened { facts: Facts, px: [usize; 2], full: [u32; 2] },
    Ready(Ready),
    /// The photo in full resolution is ready.
    Big,
    Picked(Option<Swatch>),
    Neutral(Option<[f32; 2]>),
    Zone(Option<Paint>, Zone),
    Auto(Box<Look>),
    White(Option<[f32; 2]>),
    Camera(Option<Arc<Match>>),
    Upright(Option<Shape>),
    /// What the photo is about, in the unturned photo.
    Frame(Subject),
    Painted(Option<Paint>),
    /// `true` at the end: it corrects the last one.
    Object(Option<Paint>, bool, Vec<Click>, bool),
    /// The system is downloading the better selection.
    Later,
    /// Source for a repaired place that Lightroom will use.
    Source(Arc<Vec<Paint>>, [f32; 2]),
    Failed,
}

#[derive(Clone, PartialEq)]
struct Job {
    look: Look,
    compare: bool,
    show: Option<Show>,
    /// Mark pure black, overexposure.
    warn: [bool; 2],
    /// The visible part when zoomed in.
    part: Option<[f32; 4]>,
    /// The better fill is at hand; once it arrives, the photo is computed again.
    modern: bool,
}

/// A part of the photo that is found by itself.
#[derive(Clone, Copy, PartialEq)]
pub enum Zone {
    Sky,
    Subject,
    Behind,
}

enum Order {
    Past,
    Show(u64, Job),
    Big(Pixels),
    Pick(Look, [f32; 2]),
    Neutral([f32; 2], bool),
    /// The whole sky or everything behind the subject.
    Zone(Zone),
    /// Light that suits the photo.
    Auto(Look),
    /// White balance by the whole photo.
    White(bool),
    /// Colors of the camera's own JPEG.
    Camera,
    /// Perspective by the lines in the photo.
    Upright(Shape),
    Frame,
    Layer(Look, Swatch),
    /// The object at a place of the unturned photo.
    /// `true` when a layer should come of it, otherwise it gets removed. Other clicks correct the first one.
    Object(Vec<Click>, bool),
}

/// Loaded photo: facts from the file and dimensions.
#[derive(Clone, Copy)]
pub struct Photo {
    pub facts: Facts,
    /// Dimensions the way the photo is turned in the file.
    pub px: [usize; 2],
    pub full: [u32; 2],
}

impl Photo {
    pub fn plain(&self) -> [f32; 2] {
        edit::plain_size(self.px, self.facts.orientation).map(|n| n as f32)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Brush,
    Line,
    Round,
    Light,
}

impl Kind {
    pub const ALL: [(Kind, &'static str); 4] =
        [(Kind::Brush, mark("Brush")), (Kind::Line, mark("Gradient")), (Kind::Round, mark("Circle")), (Kind::Light, mark("By brightness"))];

    pub fn of(a: &Area) -> Kind {
        match a {
            Area::Brush(_) => Kind::Brush,
            Area::Line { .. } => Kind::Line,
            Area::Round { .. } => Kind::Round,
            Area::Light(_) => Kind::Light,
        }
    }

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|k| k.0 == self).map_or("", |k| tr(k.1))
    }

    pub fn start(self) -> Area {
        match self {
            Kind::Brush => Area::Brush(Arc::default()),
            Kind::Line => Area::Line { zero: [0.5, 0.6], full: [0.5, 0.3] },
            Kind::Round => Area::Round { rect: [0.3, 0.3, 0.7, 0.7], angle: 0.0, feather: 0.5 },
            Kind::Light => Area::Light([0.55, 0.8, 1.0, 1.0]),
        }
    }

    pub fn tool(self) -> Tool {
        match self {
            Kind::Brush => Tool::Brush,
            Kind::Line => Tool::Line,
            Kind::Round => Tool::Round,
            Kind::Light => Tool::Hand,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Hand,
    Crop,
    /// Adds to the layer.
    Brush,
    /// Takes away from the layer.
    Eraser,
    /// Undoes manual corrections of the layer.
    Restore,
    Line,
    Round,
    Remove,
    /// Click an object, a layer is made of it.
    Thing,
    /// Picker for choosing a color.
    Pick,
    /// Picker for a place that should be gray.
    White,
}

impl Tool {
    /// Does it draw into a layer?
    pub fn paints(self) -> bool {
        matches!(self, Tool::Brush | Tool::Eraser | Tool::Restore)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    Light,
    Color,
    Detail,
    Shape,
    Fix,
    /// Presets, versions and history.
    Looks,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Brush {
    /// Radius as a fraction of the longer side of the photo.
    pub size: f32,
    pub hard: f32,
    pub flow: f32,
}

/// What stays set for the next photo too.
#[derive(Clone, Copy, PartialEq)]
pub struct Prefs {
    pub tab: Tab,
    pub brush: Brush,
    /// Radius for removing.
    pub fix: f32,
    /// A click removes a whole object instead of painting.
    pub object: bool,
    pub band: usize,
    pub channel: usize,
    /// Color editor: the picked color instead of the eight basic ones.
    pub picked: bool,
    /// Show red while drawing into a layer.
    pub red: bool,
    /// Mark pure black and overexposure on the photo.
    pub warn: [bool; 2],
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            tab: Tab::Light,
            brush: Brush { size: 0.05, hard: 0.3, flow: 0.8 },
            fix: 0.018,
            object: false,
            band: 0,
            channel: 0,
            picked: false,
            red: true,
            warn: [false; 2],
        }
    }
}

/// Sharp cutout when zoomed in.
pub struct Detail {
    pub after: TextureHandle,
    pub before: Option<TextureHandle>,
    pub lost: Option<TextureHandle>,
    pub part: [f32; 4],
    pub shape: Shape,
}

pub struct Editor {
    pub item: Arc<Item>,
    pub look: Look,
    /// Settings at opening; without a change nothing is written.
    start: Look,
    pub hidden: Vec<&'static str>,
    pub photo: Option<Photo>,
    first: First,
    asked: Option<Job>,
    count: u64,
    jobs: Sender<Order>,
    inbox: Receiver<Msg>,
    pub after: Option<TextureHandle>,
    pub before: Option<TextureHandle>,
    /// What the picture of the whole photo corresponds to, and whether it is unmarked and sharp.
    drawn: Option<(Look, bool, bool)>,
    pub detail: Option<Detail>,
    pub hist: Option<Box<Hist>>,
    /// What part of the photo is pure black and what part overexposed.
    pub share: [f32; 2],
    pub lost: Option<TextureHandle>,
    /// Since when the result is awaited.
    pub waits: Option<Instant>,
    /// Full resolution: requested, ready.
    big: (bool, bool),
    part: Option<[f32; 4]>,
    pub failed: bool,
    pub compare: bool,
    pub split: f32,
    pub tool: Tool,
    pub prefs: Prefs,
    pub ratio: usize,
    pub grip: Option<[bool; 4]>,
    /// Crop before tilting; leveling the horizon takes only what is necessary from it.
    pub wish: Shape,
    /// Selected layer; `None` is the background, the whole photo.
    pub chosen: Option<usize>,
    /// Selected part of the layer.
    pub part_of: usize,
    pub hold: Option<(stage::Hold, [f32; 2])>,
    /// Is the layer marked in red? Changes by itself until a person decides it.
    pub show_mask: bool,
    by_hand: bool,
    /// Sliders of the selected layer in the last frame.
    seen: Option<(usize, Sliders)>,
    /// Parts of the layer the current stroke goes into.
    pub inks: Vec<usize>,
    /// The picked color in the color editor and whether to show everything it catches.
    pub swatch: usize,
    pub show_color: bool,
    /// The selected repaired place and the stroke being drawn.
    pub spot: Option<usize>,
    pub wet: Option<Paint>,
    /// The selected place is being moved elsewhere; `true` leaves the original where it was.
    pub carry: Option<bool>,
    /// An object is being searched for.
    pub seeking: bool,
    /// Clicks the last selected object came from, and what was found.
    clicks: Vec<Click>,
    found: Option<Paint>,
    /// Display pixels per photo pixel; `None` is the whole photo.
    pub zoom: Option<f32>,
    pub pan: Vec2,
    /// The Z key was pressed; the area with the photo knows where the cursor is.
    pub jump: bool,
    past: Vec<Look>,
    future: Vec<Look>,
    /// The state the next undo returns to.
    settled: Look,
    /// Message to be shown.
    pub news: Option<String>,
    /// Shown instead of the edits while the mouse is over a preset, a version or a step.
    pub peek: Option<Look>,
    pub versions: Arc<Vec<Version>>,
    /// Versions at opening.
    kept: Arc<Vec<Version>>,
    /// States saved earlier; `None` until someone wants to see them.
    pub saved: Option<Vec<Past>>,
    asked_past: bool,
    /// The name being written: of a preset (`true`) or of a version.
    pub naming: Option<(bool, String)>,
}

pub const RATIOS: [(&str, Option<f32>); 8] = [
    (mark("Free"), None),
    (mark("Original"), Some(0.0)),
    ("1 : 1", Some(1.0)),
    ("3 : 2", Some(1.5)),
    ("2 : 3", Some(2.0 / 3.0)),
    ("4 : 3", Some(4.0 / 3.0)),
    ("16 : 9", Some(16.0 / 9.0)),
    ("9 : 16", Some(9.0 / 16.0)),
];

// ---------------------------------------------------------------- background computation

/// The photo in one resolution: the original and one with repaired places.
struct Level {
    first: Base,
    now: Option<Base>,
    healed: Vec<Spot>,
    /// Was the better fill at hand?
    modern: bool,
    /// The healed photo with sharpening and noise reduction, and what it was made with.
    tuned: Option<Base>,
    fine: Fine,
    camera: Option<Arc<Match>>,
    /// Size against the full photo.
    scale: f32,
}

impl Level {
    fn new(first: Base, full: [u32; 2]) -> Self {
        let long = |s: [f32; 2]| s[0].max(s[1]).max(1.0);
        let scale = long(first.size()) / long(full.map(|n| n as f32));
        Self { first, now: None, healed: Vec::new(), modern: false, tuned: None, fine: Fine::default(), camera: None, scale }
    }

    fn healed(&self) -> &Base {
        self.now.as_ref().unwrap_or(&self.first)
    }

    fn base(&self) -> &Base {
        self.tuned.as_ref().unwrap_or(self.healed())
    }

    /// Repairs, then sharpening and noise. Returns whether the picture changed.
    fn prepare(&mut self, look: &Look, salt: u64, found: impl FnMut(&Spot, [f32; 2])) -> bool {
        let changed = self.heal(&look.spots, salt, found);
        // Grain is drawn over the finished picture.
        let f = Fine { grain: 0.0, size: 0.0, ..look.fine };
        if !changed && f == self.fine && look.camera == self.camera {
            return false;
        }
        self.fine = f;
        self.camera = look.camera.clone();
        let b = self.healed();
        let mut made = detail::apply(b.pixels(), &f, self.scale);
        if let Some(m) = &self.camera {
            film::repaint(made.get_or_insert_with(|| b.pixels().clone()), m);
        }
        let made = made.map(|p| Base::new(p, b.facts));
        let was = std::mem::replace(&mut self.tuned, made).is_some();
        changed || was || self.tuned.is_some()
    }

    /// Adds repairs; finished ones are not computed again. Returns whether the picture changed.
    fn heal(&mut self, spots: &[Spot], salt: u64, mut found: impl FnMut(&Spot, [f32; 2])) -> bool {
        let known = self.healed.len();
        let modern = model::ready();
        let same = modern == self.modern || !self.healed.iter().any(Spot::modern);
        self.modern = modern;
        let kept = same && known <= spots.len() && self.healed.iter().zip(spots).all(|(a, b)| Spot::same_fill(a, b));
        if kept && known == spots.len() {
            return false;
        }
        self.healed = spots.to_vec();
        if spots.is_empty() {
            self.now = None;
            return true;
        }
        let from = if kept { known } else { 0 };
        let start = if kept { self.healed() } else { &self.first };
        let (mut px, facts) = (start.pixels().clone(), start.facts);
        for s in &spots[from..] {
            if s.kind == retouch::Kind::Smart
                && s.origin.is_none()
                && let Some(d) = retouch::source(&px, facts.orientation, s, salt)
            {
                found(s, d);
            }
            retouch::apply_on(&mut px, Some(self.first.pixels()), facts.orientation, std::slice::from_ref(s), salt);
        }
        self.now = Some(Base::new(px, facts));
        true
    }
}

/// Distribution of brightness and colors and the share of pure black and overexposure.
pub fn histogram(p: &Pixels) -> (Box<Hist>, [f32; 2]) {
    let mut n = Box::new([[0.0f32; 128]; 4]);
    let (mut count, mut share) = (0.0f32, [0.0f32; 2]);
    // An odd step, so that an even width does not read the same columns all the time.
    for c in p.px.iter().step_by((p.px.len() / 200_000).max(1) | 1).filter(|c| **c != edit::EMPTY) {
        count += 1.0;
        if let Some(i) = edit::lost(*c) {
            share[i] += 1.0;
        }
        let y = (c.r() as u32 * 54 + c.g() as u32 * 183 + c.b() as u32 * 19) >> 8;
        for (h, v) in n.iter_mut().zip([y as u8, c.r(), c.g(), c.b()]) {
            h[v as usize / 2] += 1.0;
        }
    }
    // A narrow column of overexposed points must not squash the rest; the height follows ordinary values.
    let top = n.iter().flat_map(|h| &h[2..126]).fold(1.0f32, |a, b| a.max(*b));
    n.iter_mut().flatten().for_each(|v| *v = (*v / top).min(1.0).sqrt());
    (n, share.map(|s| s / count.max(1.0)))
}

/// The object under the first click, corrected by the others. Also says whether more clicks can correct it,
/// and whether the system is only now getting ready for that.
fn object(px: &Pixels, file: u16, clicks: &mut Vec<Click>, layer: bool, selector: &mut Option<Option<Selector>>) -> (Option<Paint>, bool, bool) {
    let Some(first) = clicks.first().copied() else { return Default::default() };
    let simple = || retouch::object(px, file, first.0, if layer { retouch::TIGHT } else { retouch::EDGE });
    // Whole things are removed, not parts of them; there the simpler way comes first.
    if !layer && let Some(s) = simple() {
        return (Some(s), false, false);
    }
    let more = clicks.len() > 1;
    let me = selector.get_or_insert_with(|| Selector::start(px));
    let mut turned: Vec<Click> = clicks.iter().map(|(p, on)| (edit::turned(file, *p), *on)).collect();
    let mut answer = me.as_mut().map(|s| s.find(&mut turned));
    if let Some(None) = answer {
        // A failed helper stays failed, a new one usually works.
        *me = Selector::start(px);
        answer = me.as_mut().map(|s| s.find(&mut turned));
    }
    *clicks = turned.iter().map(|(p, on)| (edit::unturned(file, *p), *on)).collect();
    if let Some(None) = answer {
        *me = None;
    }
    let (edge, later) = (if layer { retouch::TIGHT } else { retouch::EDGE }, matches!(answer, Some(Some(Answer::Later))));
    match answer.flatten() {
        Some(Answer::Found(o)) if let Some(s) = retouch::selected(&o, px.size, file, edge) => (Some(s), layer, false),
        // The other way knows nothing about corrections.
        _ if more => (None, false, later),
        _ if layer => (simple(), false, later),
        _ => (None, false, later),
    }
}

fn run(i: &Item, target: u32, todo: &Receiver<Order>, send: impl Fn(Msg) -> bool) {
    let target = settings::of(i).reach(target).min(BIGGEST);
    let made = std::panic::catch_unwind(|| {
        let d = decode::system(i, target, None, &|| true)?;
        let facts = Facts { orientation: d.turn.max(1), ..settings::facts(i, true) };
        Some((d, facts))
    });
    let Some((d, facts)) = made.ok().flatten() else {
        send(Msg::Failed);
        return;
    };
    if !send(Msg::Opened { facts, px: d.px.size, full: d.full }) {
        return;
    }
    let salt = settings::salt(i);
    let mut sharp = Level::new(Base::new(d.px, facts), d.full);
    let mut small = sharp.first.smaller(QUICK);
    let mut big: Option<Level> = None;
    let mut whole: Option<Job> = None;
    let mut queue: VecDeque<Order> = VecDeque::new();
    // Starts with the first click; the inner `None` means that it does not work here.
    let mut selector: Option<Option<Selector>> = None;
    // Did a newer job arrive meanwhile? Then the old one need not be finished.
    let newer = |q: &mut VecDeque<Order>| {
        q.extend(todo.try_iter());
        q.iter().any(|o| matches!(o, Order::Show(..)))
    };
    loop {
        if queue.is_empty() {
            let Ok(o) = todo.recv() else { return };
            queue.push_back(o);
        }
        queue.extend(todo.try_iter());
        // Only the last position of the sliders counts.
        let mut last = None;
        let mut ok = true;
        for o in queue.drain(..) {
            ok &= match o {
                Order::Show(n, j) => {
                    last = Some((n, j));
                    true
                }
                Order::Big(px) => {
                    big = Some(Level::new(Base::new(px, facts), d.full));
                    send(Msg::Big)
                }
                Order::Pick(l, p) => send(Msg::Picked(Swatch::new(sharp.base().pick(&l, p)))),
                Order::Neutral(p, raw) => send(Msg::Neutral(sharp.base().neutral(p, raw))),
                Order::Object(mut clicks, layer) => {
                    let (b, more) = (sharp.base(), clicks.len() > 1);
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| object(b.pixels(), b.facts.orientation, &mut clicks, layer, &mut selector)));
                    let (found, by_clicks, later) = made.unwrap_or_default();
                    (!later || send(Msg::Later)) && send(Msg::Object(found, layer, if by_clicks { clicks } else { Vec::new() }, more))
                }
                Order::Zone(z) => {
                    let b = sharp.healed();
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match z {
                        Zone::Sky => sky::sky(b.pixels(), facts.orientation),
                        Zone::Behind | Zone::Subject => sky::subject(b.pixels(), facts.orientation),
                    }));
                    send(Msg::Zone(made.ok().flatten(), z))
                }
                Order::Auto(l) => send(Msg::Auto(Box::new(sharp.base().auto(&l)))),
                Order::White(raw) => send(Msg::White(sharp.base().auto_white(raw))),
                Order::Camera => {
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| film::learn(sharp.first.pixels(), &decode::own_preview(i, 1200)?)));
                    send(Msg::Camera(made.ok().flatten().map(Arc::new)))
                }
                Order::Upright(s) => {
                    let b = sharp.healed();
                    send(Msg::Upright(upright::upright(b.pixels(), facts.orientation, &s, b.size())))
                }
                Order::Frame => {
                    let b = sharp.healed();
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame::subject(&b.pixels().shrunk(1024)))).unwrap_or_default();
                    let back = |a: Vec<frame::Area>| {
                        let one = |a: frame::Area| {
                            let (p, q) = (edit::unturned(facts.orientation, [a[0], a[1]]), edit::unturned(facts.orientation, [a[2], a[3]]));
                            [p[0].min(q[0]), p[1].min(q[1]), p[0].max(q[0]), p[1].max(q[1])]
                        };
                        a.into_iter().map(one).collect()
                    };
                    send(Msg::Frame(Subject { people: back(made.people), things: back(made.things) }))
                }
                Order::Past => send(Msg::Past(crate::history::of(&i.path, i.kind == decode::Kind::Raw))),
                Order::Layer(l, s) => send(Msg::Painted(sharp.base().color_mask(&l, &s))),
            };
        }
        if !ok {
            return;
        }
        let Some((n, job)) = last else { continue };
        let plain = Look { shape: job.look.shape, ..Look::default() };
        let ready = |part: Option<[f32; 4]>, after: Pixels, before, sharp| {
            let hist = (part.is_none() && job.show.is_none()).then(|| histogram(&after));
            // Overexposure could not be told apart under the red of a layer.
            let lost = if job.show.is_none() && job.warn != [false; 2] { edit::warning(&after, job.warn) } else { None };
            Msg::Ready(Ready { lost, part, after, before, look: job.look.clone(), marked: job.show.is_some(), sharp, hist, job: n })
        };
        let mut close = false;
        if let (Some(p), Some(b)) = (job.part, &mut big) {
            b.prepare(&job.look, salt, |_, _| {});
            let (after, at) = b.base().render_part(&job.look, job.show.as_ref(), p);
            let before = job.compare.then(|| b.first.render_part(&plain, None, p).0);
            if !send(ready(Some(at), after, before, true)) {
                return;
            }
            close = true;
            if newer(&mut queue) {
                continue;
            }
        }
        let same = Job { part: None, ..job.clone() };
        if whole.as_ref() == Some(&same) {
            continue;
        }
        let healed = sharp.prepare(&job.look, salt, |s, d| {
            send(Msg::Source(s.strokes.clone(), d));
        });
        if healed {
            small = sharp.base().smaller(QUICK);
        }
        for (b, first, fine) in small.iter().filter(|_| !close).map(|b| (b, b, false)).chain([(sharp.base(), &sharp.first, true)]) {
            let after = b.render_with(&job.look, job.show.as_ref());
            let before = job.compare.then(|| first.render(&plain));
            if !send(ready(None, after, before, fine)) {
                return;
            }
            if fine {
                whole = Some(same.clone());
            } else if newer(&mut queue) {
                break;
            }
        }
    }
}

// ---------------------------------------------------------------- state

impl Editor {
    pub fn new(item: Arc<Item>, target: u32, first: First, ctx: &egui::Context) -> Self {
        let (jobs, todo) = channel();
        let (tx, inbox) = channel();
        let (i, c) = (item.clone(), ctx.clone());
        std::thread::spawn(move || {
            run(&i, target, &todo, |m| {
                let ok = tx.send(m).is_ok();
                c.request_repaint();
                ok
            });
        });
        let s = settings::of(&item);
        Self {
            item,
            look: s.look.clone(),
            start: s.look.clone(),
            settled: s.look.clone(),
            hidden: s.hidden.clone(),
            photo: None,
            first,
            asked: None,
            count: 0,
            jobs,
            inbox,
            after: None,
            before: None,
            drawn: None,
            detail: None,
            hist: None,
            share: [0.0; 2],
            lost: None,
            waits: None,
            big: (false, false),
            part: None,
            failed: false,
            compare: false,
            split: 0.5,
            tool: Tool::Hand,
            prefs: ctx.data_mut(|d| d.get_temp(Id::unique("edit-prefs"))).unwrap_or_default(),
            ratio: 0,
            grip: None,
            wish: s.look.shape,
            chosen: None,
            part_of: 0,
            hold: None,
            show_mask: false,
            by_hand: false,
            seen: None,
            inks: Vec::new(),
            swatch: 0,
            show_color: false,
            spot: None,
            wet: None,
            carry: None,
            seeking: false,
            clicks: Vec::new(),
            found: None,
            zoom: None,
            pan: Vec2::ZERO,
            jump: false,
            past: Vec::new(),
            future: Vec::new(),
            news: None,
            peek: None,
            versions: s.versions.clone(),
            kept: s.versions.clone(),
            saved: None,
            asked_past: false,
            naming: None,
        }
    }

    /// Is a finished sharp picture on screen?
    pub fn done(&self) -> bool {
        self.failed || (self.after.is_some() && self.waits.is_none() && !self.seeking)
    }

    /// Can the picture the camera made be compared with the developed one?
    pub fn has_camera(&self) -> bool {
        self.is_raw() && self.item.ext != "dng"
    }

    pub fn is_raw(&self) -> bool {
        self.item.kind == decode::Kind::Raw
    }

    /// Adds a turn to the present one; the numbers are as in EXIF.
    pub fn orient(&mut self, then: u16) {
        let Some(p) = &self.photo else { return };
        let s = &mut self.look.shape;
        let to = edit::joined(s.shown(p.facts.orientation), then);
        s.orientation = if to == p.facts.orientation { 0 } else { to };
        self.wish.orientation = s.orientation;
        self.fit();
    }

    pub fn fit(&mut self) {
        (self.zoom, self.pan) = (None, Vec2::ZERO);
    }

    /// Chooses a tool and opens the part of the panel that belongs to it.
    pub fn take(&mut self, t: Tool) {
        let was = std::mem::replace(&mut self.tool, t);
        (self.hold, self.wet, self.grip, self.carry) = (None, None, None, None);
        match t {
            Tool::Crop => {
                self.compare = false;
                self.fit();
                self.prefs.tab = Tab::Shape;
            }
            Tool::Remove => {
                self.compare = false;
                self.prefs.tab = Tab::Fix;
            }
            Tool::Brush | Tool::Eraser | Tool::Restore | Tool::Line | Tool::Round => {
                self.compare = false;
                // Taking away works only from a layer; most likely it is the last one.
                if matches!(t, Tool::Eraser | Tool::Restore) && self.chosen.is_none() {
                    self.chosen = self.look.locals.iter().rposition(|l| !l.foreign && !l.old);
                    self.part_of = 0;
                }
                if matches!(self.prefs.tab, Tab::Shape | Tab::Fix) {
                    self.prefs.tab = Tab::Light;
                }
                if matches!(t, Tool::Line | Tool::Round) && !self.aim(t) {
                    // The selected layer has no such shape, a drag creates a new one.
                    self.chosen = None;
                }
            }
            Tool::Thing => {
                (self.compare, self.chosen) = (false, None);
                if matches!(self.prefs.tab, Tab::Shape | Tab::Fix) {
                    self.prefs.tab = Tab::Light;
                }
            }
            Tool::Pick | Tool::White => {
                self.compare = false;
                self.prefs.tab = Tab::Color;
                self.prefs.picked |= t == Tool::Pick;
                self.chosen = None;
            }
            Tool::Hand => {}
        }
        if was == Tool::Crop && t != Tool::Crop {
            self.fit();
        }
        if t != Tool::Remove {
            self.spot = None;
        }
        self.reveal();
    }

    /// Red must be visible while the layer changes nothing yet and while drawing into it.
    pub fn reveal(&mut self) {
        match self.layer() {
            None => (self.show_mask, self.by_hand) = (false, false),
            Some(_) if self.by_hand => {}
            Some(_) => self.show_mask = self.untouched() || (self.tool.paints() && self.prefs.red),
        }
    }

    /// The selected layer changes nothing so far.
    pub fn untouched(&self) -> bool {
        self.layer().is_some_and(|l| l.look == Sliders::default())
    }

    /// A person turned the red on or off themselves.
    pub fn flip_mask(&mut self) {
        if self.layer().is_none() {
            return;
        }
        self.show_mask = !self.show_mask;
        self.by_hand = self.show_mask;
        if self.tool.paints() {
            self.prefs.red = self.show_mask;
        }
    }

    /// Whoever moves a slider of the layer wants to see the result, not the red.
    fn watch_sliders(&mut self) {
        let now = self.chosen.zip(self.layer().map(|l| l.look));
        if let (Some(a), Some(b)) = (&self.seen, &now)
            && a.0 == b.0
            && a.1 != b.1
            && !self.by_hand
        {
            self.show_mask = false;
        }
        self.seen = now;
    }

    /// Tool that changes the shape of the selected layer: gradient and circle are dragged, otherwise the hand.
    pub fn shape_tool(&self) -> Tool {
        let mut tools = self.layer().into_iter().flat_map(|l| &l.parts).map(|p| Kind::of(&p.area).tool());
        tools.find(|t| matches!(t, Tool::Line | Tool::Round)).unwrap_or(Tool::Hand)
    }

    /// Selects the part of the layer the tool edits. `false` if there is none.
    fn aim(&mut self, t: Tool) -> bool {
        let Some(l) = self.layer() else { return false };
        let fits = |p: &Part| Kind::of(&p.area).tool() == t;
        if l.parts.get(self.part_of).is_some_and(fits) {
            return true;
        }
        let Some(i) = l.parts.iter().rposition(fits) else { return false };
        self.part_of = i;
        true
    }

    /// The selected layer, if it can be changed.
    pub fn layer(&self) -> Option<&Local> {
        self.look.locals.get(self.chosen?).filter(|l| !l.foreign && !l.old)
    }

    pub fn layer_mut(&mut self) -> Option<&mut Local> {
        let i = self.chosen?;
        self.layer()?;
        Arc::make_mut(&mut self.look.locals).get_mut(i)
    }

    /// Selects a layer and with it the tool that changes its area.
    pub fn choose(&mut self, i: Option<usize>) {
        (self.chosen, self.part_of, self.hold, self.by_hand) = (i, 0, None, false);
        let tool = match self.layer().and_then(|l| l.parts.first()) {
            Some(p) => Kind::of(&p.area).tool(),
            None => Tool::Hand,
        };
        self.take(tool);
    }

    pub fn add_layer(&mut self, area: Area, name: &str) {
        let mut n = 1;
        while self.look.locals.iter().any(|l| l.name == format!("{name} {n}")) {
            n += 1;
        }
        let tool = Kind::of(&area).tool();
        Arc::make_mut(&mut self.look.locals).push(Local::new(format!("{name} {n}"), area));
        (self.chosen, self.part_of) = (Some(self.look.locals.len() - 1), 0);
        if self.tool != tool && !(self.tool == Tool::Eraser && tool == Tool::Brush) {
            self.take(tool);
        }
        (self.compare, self.by_hand) = (false, false);
        self.reveal();
    }

    pub fn remove_layer(&mut self, i: usize) {
        Arc::make_mut(&mut self.look.locals).remove(i);
        self.choose(None);
    }

    pub fn duplicate_layer(&mut self, i: usize) {
        let all = Arc::make_mut(&mut self.look.locals);
        let mut l = all[i].clone();
        l.origin = None;
        l.name = trf("{} copy", &[&l.name]);
        all.insert(i + 1, l);
        self.choose(Some(i + 1));
    }

    pub fn remove_spot(&mut self, i: usize) {
        if i < self.look.spots.len() {
            Arc::make_mut(&mut self.look.spots).remove(i);
        }
        (self.spot, self.carry) = (None, None);
    }

    /// Finds the object under a place and removes it, or makes a layer of it.
    pub fn seek(&mut self, p: [f32; 2], layer: bool) {
        self.clicks = Vec::new();
        self.seeking = self.jobs.send(Order::Object(vec![(p, true)], layer)).is_ok();
    }

    /// The layer selected by clicks that other clicks can still correct.
    pub fn clicked(&self) -> Option<&Local> {
        let l = self.layer().filter(|_| !self.clicks.is_empty())?;
        // After an undo or painting into it the clicks no longer say what it covers.
        matches!(&l.parts[..], [Part { area: Area::Brush(s), .. }] if s.first() == self.found.as_ref() && s.len() == 1).then_some(l)
    }

    /// Another click in the selection: adds a place to it or takes it away.
    pub fn correct(&mut self, p: [f32; 2], add: bool) {
        let mut all = self.clicks.clone();
        all.push((p, add));
        self.seeking = self.jobs.send(Order::Object(all, true)).is_ok();
    }

    /// The better fill has just been downloaded: the repairs made here so far use it too.
    pub fn modernize(&mut self) {
        let chosen = self.spot;
        for (i, s) in Arc::make_mut(&mut self.look.spots).iter_mut().enumerate() {
            if s.kind == retouch::Kind::Smart && !s.foreign && (s.origin.is_none() || chosen == Some(i)) && !s.modern() {
                s.variant = retouch::MODEL;
            }
        }
    }

    /// Moves the thing under the selected place by `d`.
    pub fn relocate(&mut self, d: [f32; 2], keep: bool) {
        let Some(i) = self.spot.filter(|i| *i < self.look.spots.len()) else { return };
        self.spot = Some(retouch::relocate(Arc::make_mut(&mut self.look.spots), i, d, keep));
    }

    /// Returns everything to the unedited state; this can be undone.
    pub fn reset(&mut self) {
        self.look = Look::default();
        (self.ratio, self.wish) = (0, Shape::default());
        self.choose(None);
        self.fit();
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty() || self.look != self.settled
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn undo(&mut self) {
        self.settle();
        if let Some(l) = self.past.pop() {
            self.future.push(std::mem::replace(&mut self.look, l));
            self.landed();
        }
    }

    pub fn redo(&mut self) {
        self.settle();
        if let Some(l) = self.future.pop() {
            self.past.push(std::mem::replace(&mut self.look, l));
            self.landed();
        }
    }

    /// Steps of this session, the oldest first, and which one is current.
    pub fn steps(&self) -> (Vec<&Look>, usize) {
        let all: Vec<_> = self.past.iter().chain([&self.look]).chain(self.future.iter().rev()).collect();
        (all, self.past.len())
    }

    /// Goes to a step from the list above.
    pub fn go(&mut self, to: usize) {
        self.settle();
        while self.past.len() > to {
            self.undo();
        }
        while self.past.len() < to && self.can_redo() {
            self.redo();
        }
    }

    /// Puts a whole look on the photo, as one step.
    pub fn wear(&mut self, l: Look) {
        self.settle();
        self.look = l;
        self.settle();
        self.landed();
    }

    /// The panel wants to show what was saved earlier; it is read in the background.
    pub fn want_past(&mut self) {
        if !std::mem::replace(&mut self.asked_past, true) {
            let _ = self.jobs.send(Order::Past);
        }
    }

    fn landed(&mut self) {
        self.settled = self.look.clone();
        self.wish = self.look.shape;
        self.chosen = self.chosen.filter(|i| *i < self.look.locals.len());
        self.spot = self.spot.filter(|i| *i < self.look.spots.len());
        (self.part_of, self.hold, self.wet, self.seen, self.carry) = (0, None, None, None, None);
        self.reveal();
    }

    /// Records a finished change as a step that can be returned to.
    fn settle(&mut self) {
        if self.look != self.settled {
            self.past.push(std::mem::replace(&mut self.settled, self.look.clone()));
            if self.past.len() > STEPS {
                self.past.remove(0);
            }
            self.future.clear();
        }
    }

    /// Takes the color from a place of the unturned photo.
    pub fn pick(&mut self, p: [f32; 2]) {
        let _ = match self.tool {
            Tool::White => self.jobs.send(Order::Neutral(p, self.is_raw())),
            _ => self.jobs.send(Order::Pick(self.look.clone(), p)),
        };
    }

    pub fn find_zone(&mut self, z: Zone) {
        self.seeking = self.jobs.send(Order::Zone(z)).is_ok();
    }

    pub fn auto_light(&mut self) {
        let _ = self.jobs.send(Order::Auto(self.look.clone()));
    }

    pub fn auto_white(&mut self) {
        let _ = self.jobs.send(Order::White(self.is_raw()));
    }

    /// Colors as in the camera's own JPEG; pressed again they go away.
    pub fn camera_colors(&mut self) {
        if self.look.camera.take().is_none() {
            let _ = self.jobs.send(Order::Camera);
        }
    }

    /// Leveling by hand is undone, the lines decide.
    pub fn upright(&mut self) {
        if self.look.shape.angle != 0.0 {
            self.whole_photo();
        }
        let _ = self.jobs.send(Order::Upright(self.look.shape));
    }

    /// Looks for a nicer crop.
    pub fn suggest_crop(&mut self) {
        let _ = self.jobs.send(Order::Frame);
    }

    fn frame(&mut self, s: &Subject) {
        let Some(p) = &self.photo else { return };
        let (size, file, shape) = (p.plain(), p.facts.orientation, self.look.shape);
        let seen = |a: &Vec<frame::Area>| a.iter().map(|a| shape.box_in_view(*a, size, file)).collect();
        let ratio = self.crop_ratio();
        match frame::frame(&Subject { people: seen(&s.people), things: seen(&s.things) }, ratio.unwrap_or(1.0), ratio.is_some()) {
            Some(f) => {
                if self.tool != Tool::Crop {
                    self.take(Tool::Crop);
                }
                self.set_crop(f);
            }
            None => self.news = Some(tr("Nothing better was found, the photo is fine as it is").into()),
        }
    }

    pub fn layer_from_color(&mut self) {
        if let Some(s) = self.look.colors.get(self.swatch) {
            let _ = self.jobs.send(Order::Layer(self.look.clone(), *s));
        }
    }

    /// What should be visible: the whole photo when cropping.
    fn shown(&self) -> Job {
        if let Some(l) = &self.peek {
            return Job { look: l.clone(), warn: self.prefs.warn, compare: false, show: None, part: self.part.filter(|_| self.big.1), modern: model::ready() };
        }
        let mut look = self.look.clone();
        if let Some(p) = self.photo.filter(|_| self.tool == Tool::Crop) {
            look.shape = look.shape.around(p.plain());
        }
        let color = self.look.colors.get(self.swatch).filter(|_| self.show_color && self.prefs.tab == Tab::Color && self.prefs.picked);
        let layer = self.layer().filter(|_| self.tool != Tool::Crop && self.show_mask);
        let show = color.map(|s| Show::Color(*s)).or(layer.map(|l| Show::Mask(l.clone())));
        Job { look, warn: self.prefs.warn, compare: self.compare, show: show.filter(|_| !self.compare), part: self.part.filter(|_| self.big.1), modern: model::ready() }
    }

    /// The shape the photo is currently shown with.
    pub fn shown_shape(&self) -> Shape {
        if let Some(l) = &self.peek {
            return l.shape;
        }
        match self.photo {
            Some(p) if self.tool == Tool::Crop => self.look.shape.around(p.plain()),
            _ => self.look.shape,
        }
    }

    /// The stage reports which part of the photo is visible and whether the present picture is not enough for it.
    pub fn look_at(&mut self, seen: Option<[f32; 4]>, ctx: &egui::Context) {
        let Some(v) = seen else {
            self.part = None;
            return;
        };
        let inside = |p: &[f32; 4]| p[0] <= v[0] && p[1] <= v[1] && p[2] >= v[2] && p[3] >= v[3];
        let area = |p: &[f32; 4]| (p[2] - p[0]) * (p[3] - p[1]);
        // A bit extra, so that moving does not have to compute again right away.
        if !self.part.is_some_and(|p| inside(&p) && area(&p) < area(&v) * 4.0) {
            let (w, h) = ((v[2] - v[0]) * 0.2, (v[3] - v[1]) * 0.2);
            self.part = Some([v[0] - w, v[1] - h, v[2] + w, v[3] + h].map(|x| x.clamp(0.0, 1.0)));
        }
        if !self.big.0
            && let Some(p) = &self.photo
        {
            self.big.0 = true;
            let (item, jobs, ctx) = (self.item.clone(), self.jobs.clone(), ctx.clone());
            let target = p.full[0].max(p.full[1]).min(BIGGEST);
            std::thread::spawn(move || {
                let made = std::panic::catch_unwind(|| decode::system(&item, target, None, &|| true));
                if let Some(d) = made.ok().flatten() {
                    let _ = jobs.send(Order::Big(d.px));
                    ctx.request_repaint();
                }
                // Then the slow way with more detail takes its place.
                let made = std::panic::catch_unwind(|| decode::finely(&item, target, false));
                if let Some(px) = made.ok().flatten() {
                    let _ = jobs.send(Order::Big(px));
                    ctx.request_repaint();
                }
            });
        }
    }

    fn sync(&mut self, ctx: &egui::Context) {
        let load = |name: &str, p: Pixels| ctx.load_texture(name, ColorImage::new(p.size, p.px), TextureOptions::LINEAR);
        let (mut whole, mut part) = (None, None);
        while let Ok(m) = self.inbox.try_recv() {
            match m {
                Msg::Opened { facts, px, full } => {
                    self.photo = Some(Photo { facts, px, full });
                    match std::mem::replace(&mut self.first, First::None) {
                        First::None => {}
                        First::Turn(right) => self.orient(if right { 6 } else { 8 }),
                        First::Flip(sideways) => self.orient(if sideways { 2 } else { 4 }),
                        First::Crop => self.take(Tool::Crop),
                    }
                }
                Msg::Failed => self.failed = true,
                Msg::Big => {
                    // The second one is finer, what is on screen has to be drawn from it again.
                    if std::mem::replace(&mut self.big.1, true) {
                        self.asked = None;
                    }
                }
                // We care only about the newest result.
                Msg::Ready(r) if r.part.is_some() => part = Some(r),
                Msg::Ready(r) => whole = Some(r),
                Msg::Picked(s) => self.got_color(s),
                Msg::Neutral(Some(w)) | Msg::White(Some(w)) => {
                    let kelvins = self.is_raw() && self.photo.is_some_and(|p| p.facts.white.is_some());
                    self.look.set_white(w, kelvins);
                }
                Msg::White(None) => self.news = Some(tr("The light can't be judged from this photo, pick a gray place").into()),
                Msg::Zone(found, z) => {
                    self.seeking = false;
                    match (found, z) {
                        (Some(s), Zone::Sky) => self.add_layer(Area::Brush(Arc::new(vec![s])), tr("Sky")),
                        (Some(s), Zone::Subject) => self.add_layer(Area::Brush(Arc::new(vec![s])), tr("Subject")),
                        (Some(s), Zone::Behind) => {
                            self.add_layer(Area::Brush(Arc::new(vec![s])), tr("Surroundings"));
                            if let Some(l) = self.layer_mut() {
                                l.parts[0].inverted = true;
                            }
                        }
                        (None, Zone::Sky) => self.news = Some(tr("No sky was recognized in the photo").into()),
                        (None, _) => self.news = Some(tr("Nothing stands out from the background here").into()),
                    }
                }
                Msg::Auto(l) => {
                    let to = &mut self.look;
                    (to.exposure, to.contrast, to.highlights) = (l.exposure, l.contrast, l.highlights);
                    (to.shadows, to.whites, to.blacks) = (l.shadows, l.whites, l.blacks);
                    to.vibrance = l.vibrance;
                }
                Msg::Camera(Some(m)) => self.look.camera = Some(m),
                Msg::Camera(None) => self.news = Some(tr("This photo has no usable picture from the camera").into()),
                Msg::Upright(Some(s)) => {
                    let to = &mut self.look.shape;
                    if (s.rotate, s.persp_h, s.persp_v) == (0.0, 0.0, 0.0) {
                        self.news = Some(tr("The lines in the photo are already straight").into());
                    }
                    (to.rotate, to.persp_h, to.persp_v, to.scale, to.shift) = (s.rotate, s.persp_h, s.persp_v, s.scale, s.shift);
                    self.wish = *to;
                }
                Msg::Frame(s) => self.frame(&s),
                Msg::Past(p) => self.saved = Some(p),
                Msg::Upright(None) => self.news = Some(tr("There are too few straight lines in the photo").into()),
                Msg::Neutral(None) => self.news = Some(tr("This place is too bright or too dark, try another gray one").into()),
                Msg::Painted(Some(s)) => {
                    self.show_color = false;
                    self.add_layer(Area::Brush(Arc::new(vec![s])), tr("Color"));
                    self.prefs.tab = Tab::Light;
                }
                Msg::Painted(None) => self.news = Some(tr("There is too little of this color in the photo").into()),
                Msg::Later => self.news = Some(tr("macOS is downloading a more precise selection, try it again in a while").into()),
                Msg::Object(found, layer, clicks, more) => {
                    self.seeking = false;
                    match found {
                        // Meanwhile another layer may have been chosen.
                        Some(_) if more && self.clicked().is_none() => {}
                        Some(s) if more => {
                            self.found = Some(s.clone());
                            self.clicks = clicks;
                            if let Some(l) = self.layer_mut() {
                                l.parts[0].area = Area::Brush(Arc::new(vec![s]));
                            }
                        }
                        Some(s) if layer => {
                            self.found = Some(s.clone());
                            self.add_layer(Area::Brush(Arc::new(vec![s])), tr("Object"));
                            if !clicks.is_empty() {
                                // The tool stays, so that the selection can be corrected at once.
                                (self.tool, self.clicks) = (Tool::Thing, clicks);
                                self.reveal();
                            }
                        }
                        Some(s) => {
                            let all = Arc::make_mut(&mut self.look.spots);
                            all.push(Spot::best(s));
                            self.spot = Some(all.len() - 1);
                        }
                        None => self.news = Some(tr("No object was recognized here, paint over it with the brush").into()),
                    }
                }
                Msg::Source(strokes, d) => {
                    // It is not a change that undo should return.
                    for l in [&mut self.look, &mut self.settled] {
                        if l.spots.iter().any(|s| s.strokes == strokes && s.shift != d) {
                            Arc::make_mut(&mut l.spots).iter_mut().filter(|s| s.strokes == strokes).for_each(|s| s.shift = d);
                        }
                    }
                }
            }
        }
        for r in [whole, part].into_iter().flatten() {
            if r.job == self.count && r.sharp {
                self.waits = None;
            }
            let (after, before) = (load("e", r.after), r.before.map(|p| load("b", p)));
            let lost = r.lost.map(|p| load("l", p));
            if let Some(part) = r.part {
                self.detail = Some(Detail { after, before, lost, part, shape: r.look.shape });
            } else {
                (self.after, self.before, self.lost) = (Some(after), before, lost);
                self.drawn = Some((r.look, !r.marked, r.sharp));
                if let Some((h, share)) = r.hist {
                    (self.hist, self.share) = (Some(h), share);
                }
            }
        }
        if self.photo.is_some() {
            let want = self.shown();
            if want.part.is_none() {
                self.detail = None;
            }
            if self.asked.as_ref() != Some(&want) {
                self.count += 1;
                self.waits.get_or_insert_with(Instant::now);
                let _ = self.jobs.send(Order::Show(self.count, want.clone()));
                self.asked = Some(want);
            }
        }
    }

    fn got_color(&mut self, s: Option<Swatch>) {
        match s {
            None => self.news = Some(tr("Gray can't be picked as a color, click a colored place").into()),
            Some(_) if self.look.colors.len() >= color::MOST => {
                self.news = Some(trf("You can pick at most {} colors", &[&color::MOST]));
            }
            Some(s) => {
                Arc::make_mut(&mut self.look.colors).push(s);
                self.swatch = self.look.colors.len() - 1;
            }
        }
    }

    /// Aspect ratio of the crop converted to fractions of what is on screen when cropping.
    pub fn crop_ratio(&self) -> Option<f32> {
        let q = RATIOS[self.ratio].1?;
        let p = self.photo?;
        let s = &self.look.shape;
        let [w, h] = s.around(p.plain()).size(p.px, p.facts.orientation);
        let [pw, ph] = Shape { orientation: s.orientation, ..Shape::default() }.size(p.px, p.facts.orientation);
        let q = if q == 0.0 { pw as f32 / ph as f32 } else { q };
        Some(q / (w as f32 / h.max(1) as f32))
    }

    /// Sets the crop given in fractions of the screen; it never leaves the photo.
    pub fn set_crop(&mut self, view: [f32; 4]) {
        let Some(p) = &self.photo else { return };
        let (size, file) = (p.plain(), p.facts.orientation);
        let s = &mut self.look.shape;
        *s = s.towards(s.with_view(view, size, file), size);
        self.wish = *s;
    }

    /// Fits the crop to the chosen aspect ratio.
    pub fn crop_to_ratio(&mut self) {
        let (Some(q), Some(p)) = (self.crop_ratio(), self.photo) else { return };
        let now = self.look.shape.in_view(p.plain(), p.facts.orientation);
        let fit = edit::fit_crop(now, q);
        // With a tilted photo the crop shrinks so that it has no empty corners.
        let (cx, cy) = ((fit[0] + fit[2]) * 0.5, (fit[1] + fit[3]) * 0.5);
        let near = |v: f32, c: f32| c + (v - c) * 0.05;
        let small = [near(fit[0], cx), near(fit[1], cy), near(fit[2], cx), near(fit[3], cy)];
        self.look.shape = self.look.shape.with_view(small, p.plain(), p.facts.orientation);
        self.set_crop(fit);
    }

    pub fn whole_photo(&mut self) {
        (self.look.shape.crop, self.look.shape.angle) = (WHOLE, 0.0);
        (self.ratio, self.wish) = (0, self.look.shape);
    }

    fn keys(&mut self, ctx: &egui::Context) -> Option<Press> {
        let mut out = None;
        let mut tool = None;
        ctx.input(|i| {
            let hit = |k| i.key_pressed(k);
            if i.modifiers.command {
                match (hit(Key::Z), i.modifiers.shift) {
                    (true, false) => self.undo(),
                    (true, true) => self.redo(),
                    _ => {}
                }
                if i.modifiers.shift && hit(Key::C) {
                    out = Some(Press::Copy);
                } else if i.modifiers.shift && hit(Key::V) {
                    out = Some(Press::Paste);
                } else if i.modifiers.shift && hit(Key::E) {
                    out = Some(Press::Export);
                }
                return;
            }
            for (k, t) in [
                (Key::H, Tool::Hand),
                (Key::C, Tool::Crop),
                (Key::B, Tool::Brush),
                (Key::X, Tool::Eraser),
                (Key::L, Tool::Line),
                (Key::T, Tool::Round),
                (Key::Q, Tool::Remove),
                (Key::P, Tool::Pick),
                (Key::W, Tool::White),
            ] {
                if hit(k) {
                    tool = Some(if self.tool == t { Tool::Hand } else { t });
                }
            }
            if hit(Key::Escape) || (hit(Key::Enter) && self.tool == Tool::Crop) {
                if self.carry.take().is_some() {
                } else if self.tool == Tool::Crop {
                    tool = Some(Tool::Hand)
                } else { out = Some(Press::Done) }
            }
            if hit(Key::E) {
                out = Some(Press::Done);
            }
            if hit(Key::A) {
                self.auto_light();
            }
            if hit(Key::M) {
                self.flip_mask();
            }
            if hit(Key::J) {
                // Turns both warnings on, or both off.
                self.prefs.warn = [self.prefs.warn == [false; 2]; 2];
            }
            if hit(Key::Y) && self.tool != Tool::Crop {
                self.compare = !self.compare;
            }
            if hit(Key::Z) && self.tool != Tool::Crop {
                self.jump = true;
            }
            if (hit(Key::Backspace) || hit(Key::Delete))
                && let Some(n) = self.spot
            {
                self.remove_spot(n);
            }
            for e in &i.events {
                // Square bracket keys type ú and ä on a Slovak keyboard, so the position of the key decides.
                if let egui::Event::Key { physical_key: Some(k), pressed: true, .. } = e {
                    let by = match k {
                        Key::OpenBracket => 1.0 / 1.15,
                        Key::CloseBracket => 1.15,
                        _ => continue,
                    };
                    let size = if self.tool == Tool::Remove { &mut self.prefs.fix } else { &mut self.prefs.brush.size };
                    *size = (*size * by).clamp(0.002, 0.25);
                }
            }
            let n = |k| i.num_presses(k) as isize;
            let by = n(Key::ArrowRight) + n(Key::ArrowDown) - n(Key::ArrowLeft) - n(Key::ArrowUp);
            if by != 0 {
                out = Some(Press::Step(by));
            }
        });
        if let Some(t) = tool {
            self.take(t);
        }
        out
    }
}

// ---------------------------------------------------------------- finished copy

/// Automatic light for a photo that is not open; the rest of its edits stays.
pub fn auto_look(i: &Item, old: &Look) -> Option<Look> {
    let l = closed(i, old)?.auto(old);
    Some(Look {
        exposure: l.exposure,
        contrast: l.contrast,
        highlights: l.highlights,
        shadows: l.shadows,
        whites: l.whites,
        blacks: l.blacks,
        vibrance: l.vibrance,
        ..old.clone()
    })
}

/// Automatic white balance for a photo that is not open.
pub fn auto_white(i: &Item, old: &Look) -> Option<Look> {
    let b = closed(i, old)?;
    let raw = i.kind == decode::Kind::Raw;
    let mut l = old.clone();
    l.set_white(b.auto_white(raw)?, raw && b.facts.white.is_some());
    Some(l)
}

/// Smaller pixels of a photo that is not open, as the edits get them.
fn closed(i: &Item, old: &Look) -> Option<Base> {
    let d = std::panic::catch_unwind(|| decode::system(i, 1200, None, &|| true)).ok()??;
    let facts = Facts { orientation: d.turn.max(1), ..settings::facts(i, true) };
    let mut px = d.px;
    if let Some(m) = &old.camera {
        film::repaint(&mut px, m);
    }
    Some(Base::new(px, facts))
}

// ---------------------------------------------------------------- window

#[derive(Clone, Copy, PartialEq)]
pub enum End {
    Stay,
    /// Close; the changes have already been handed over for writing.
    Close,
    /// Go to another photo and keep editing.
    Step(isize),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Press {
    Cancel,
    Done,
    Export,
    Copy,
    Paste,
    Rate(u8),
    Step(isize),
}

impl App {
    pub fn show_editor(&mut self, ui: &mut egui::Ui, e: &mut Editor, area: Rect, index: usize) -> End {
        let ctx = ui.ctx().clone();
        e.sync(&ctx);
        let typing = self.asking() || egui::Popup::is_any_open(&ctx) || ctx.egui_wants_keyboard_input();
        let mut press = if typing { None } else { e.keys(&ctx) };
        if !typing && let Some(n) = kit::star_key(&ctx) {
            press = Some(Press::Rate(n));
        }

        let top = area.with_max_y(area.top() + TOP);
        let left = Rect::from_min_max(pos2(area.left(), top.bottom()), pos2(area.left() + LEFT, area.bottom()));
        let strip = if area.width() > 1020.0 { RIGHT } else { 0.0 };
        let right = Rect::from_min_max(pos2(area.right() - strip, top.bottom()), area.max);
        let middle = Rect::from_min_max(left.right_top(), right.left_bottom());
        let preview = self.loader.slot(e.item.id).and_then(|s| s.preview.as_ref()).map(|t| (t.id(), t.resolution_vec2()));
        let meanwhile = preview.or_else(|| self.thumbs.best(e.item.id, crate::thumbs::Tier::Large));
        stage::show(ui, e, middle, meanwhile);
        press = panel::tools(ui, e, left).or(press);
        let stars = self.ratings.get(&e.item);
        press = panel::top(ui, e, top, LEFT, stars, self.copied.is_some()).or(press);
        if strip > 0.0 {
            press = self.edit_strip(ui, right, index).map(Press::Step).or(press);
        }

        e.watch_sliders();
        // A mouse drag in progress is one step, recorded only after release.
        let (down, pressed) = ctx.input(|i| (i.pointer.any_down(), i.pointer.any_pressed()));
        if !down && !pressed && !ctx.egui_wants_keyboard_input() {
            e.settle();
        }
        ctx.data_mut(|d| d.insert_temp(Id::unique("edit-prefs"), e.prefs));
        if let Some(t) = e.news.take() {
            self.say(t);
        }
        let mut end = End::Stay;
        match press {
            None => {}
            Some(Press::Cancel) => return End::Close,
            Some(Press::Done) => end = End::Close,
            Some(Press::Step(by)) => {
                let to = index.saturating_add_signed(by).min(self.view.len().saturating_sub(1));
                if to != index {
                    end = End::Step(to as isize - index as isize);
                }
            }
            Some(Press::Rate(n)) => {
                let item = e.item.clone();
                self.rate(&[item.clone()], n);
            }
            Some(Press::Copy) => self.copy_look(&e.look),
            Some(Press::Paste) => match &self.copied {
                Some(l) => {
                    e.look = actions::pasted(l, &e.look, e.is_raw());
                    self.say(tr("Edits pasted"));
                }
                None => self.say(tr("First copy the edits from another photo (⇧⌘C)")),
            },
            Some(Press::Export) => self.ask_export(vec![e.item.clone()], Some(e.look.clone())),
        }
        if end != End::Stay
            && (e.look != e.start || e.versions != e.kept)
            && let Some(p) = &e.photo
        {
            // A layer with nothing in it would only be in the way in the file.
            let empty = |l: &Local| matches!(l.parts.as_slice(), [Part { area: Area::Brush(s), .. }] if s.is_empty());
            if e.look.locals.iter().any(empty) {
                Arc::make_mut(&mut e.look.locals).retain(|l| !empty(l));
            }
            let full = e.look.shape.size(p.full.map(|n| n as usize), p.facts.orientation).map(|n| n as u32);
            // The picture from the editor can be used at once only when it shows no cropping or marked mask.
            let drawn = e.drawn.as_ref().filter(|(l, clean, _)| *clean && *l == e.look);
            let tex = e.after.clone().filter(|_| drawn.is_some());
            let sharp = drawn.is_some_and(|d| d.2);
            let look = Some(e.look.clone()).filter(|l| *l != e.start);
            let versions = Some(e.versions.clone()).filter(|v| *v != e.kept);
            self.keep_change(&e.item, Change { look, versions, ..Change::default() }, tex, full, sharp);
        }
        end
    }
}

/// Check screenshot of editing with made-up settings; `scene` is the part it should show.
pub fn demo(e: &mut Editor, scene: &str) {
    e.look = Look { exposure: 0.4, shadows: 0.4, contrast: 0.2, vibrance: 0.2, ..Look::default() };
    e.settled = e.look.clone();
    match scene {
        "mask" => {
            e.add_layer(Area::Round { rect: [0.25, 0.3, 0.65, 0.75], angle: 20.0, feather: 0.6 }, tr("Circle"));
            e.show_mask = true;
        }
        "erase" => {
            e.add_layer(Area::Line { zero: [0.5, 0.8], full: [0.5, 0.2] }, tr("Gradient"));
            e.take(Tool::Eraser);
            if let Some(l) = e.layer_mut() {
                l.look.exposure = -1.5;
                let dabs = (0..20).map(|i| [0.3 + i as f32 * 0.02, 0.3, 0.06, 0.4]).collect();
                stage::begin(l, Paint { value: 1.0, flow: 1.0, dabs }, stage::Touch::Take);
            }
        }
        "light" => {
            e.add_layer(Kind::Light.start(), tr("Brightness"));
            e.take(Tool::Eraser);
            if let Some(l) = e.layer_mut() {
                let dabs = (0..30).map(|i| [0.2 + i as f32 * 0.01, 0.2, 0.08, 0.6]).collect();
                stage::begin(l, Paint { value: 1.0, flow: 1.0, dabs }, stage::Touch::Take);
            }
        }
        "lost" => {
            (e.look.exposure, e.look.blacks, e.look.contrast) = (1.2, -1.0, 0.8);
            e.prefs.warn = [true; 2];
        }
        "layer" => e.add_layer(Kind::Light.start(), tr("Brightness")),
        "color" => {
            (e.prefs.tab, e.prefs.picked) = (Tab::Color, true);
            if let Some(mut s) = Swatch::new([0.35, 0.5, 0.75]) {
                s.shift = [0.3, 0.2, -0.1];
                e.look.colors = Arc::new(vec![s]);
            }
        }
        "remove" => {
            e.take(Tool::Remove);
            let dabs = (0..16).map(|i| [0.45 + i as f32 * 0.006, 0.55, 0.03, 1.0]).collect();
            e.look.spots = Arc::new(vec![Spot::new(Paint { value: 1.0, flow: 1.0, dabs })]);
            e.spot = Some(0);
        }
        "removed" => {
            let spot = |dabs| Spot::new(Paint { value: 1.0, flow: 1.0, dabs });
            let pole = (0..12).map(|i| [0.281, 0.365 + i as f32 * 0.007, 0.006, 1.0]).collect();
            e.look.spots = Arc::new(vec![spot(vec![[0.826, 0.56, 0.047, 1.0]]), spot(pole)]);
        }
        "object" => {
            e.take(Tool::Remove);
            e.prefs.object = true;
            e.seek([0.5, 0.6], false);
        }
        "looks" => {
            e.prefs.tab = Tab::Looks;
            e.past = vec![Look::default(), Look { exposure: 0.4, ..Look::default() }];
            e.versions = Arc::new(vec![Version { name: trf("Version {}", &[&1]), look: Look::default() }]);
        }
        "sky" => e.find_zone(Zone::Sky),
        "behind" => e.find_zone(Zone::Behind),
        "thing" => {
            e.take(Tool::Thing);
            e.seek([0.5, 0.6], true);
        }
        "crop" => e.take(Tool::Crop),
        "frame" => e.suggest_crop(),
        "zoom" => e.zoom = Some(1.0),
        "camera" => {
            e.look = Look::default();
            e.camera_colors();
        }
        "white" => {
            (e.prefs.tab, e.prefs.picked) = (Tab::Color, false);
            e.look = Look::default();
            e.auto_white();
            e.auto_light();
        }
        "film" => {
            e.prefs.tab = Tab::Looks;
            e.look = Look { film: Some(crate::film::Film { name: "Warm fade".into(), strength: 1.0 }), ..Look::default() };
        }
        _ => e.compare = true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/Landscape 04.jpg");
        let size = std::fs::metadata(&src).unwrap().len();
        let item = crate::scan::make_item(src, size, 1, 1, 1, false).unwrap();
        Editor::new(Arc::new(item), 900, First::None, &egui::Context::default())
    }

    fn wait(e: &mut Editor, done: impl Fn(&Editor) -> bool) {
        let ctx = egui::Context::default();
        for _ in 0..800 {
            e.sync(&ctx);
            if done(e) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("waited too long");
    }

    /// PIC=<photo with people> A="x y" B="x y" cargo test clicks_correct -- --ignored; blesk-helper lies next to the test.
    #[test]
    #[ignore]
    fn clicks_correct_the_layer() {
        let path = std::path::PathBuf::from(std::env::var_os("PIC").unwrap());
        let size = std::fs::metadata(&path).unwrap().len();
        let item = crate::scan::make_item(path, size, 1, 1, 1, false).unwrap();
        let mut e = Editor::new(Arc::new(item), 1600, First::None, &egui::Context::default());
        let place = |n: &str| <[f32; 2]>::try_from(std::env::var(n).unwrap().split(' ').map(|v| v.parse().unwrap()).collect::<Vec<f32>>()).unwrap();
        let (a, b) = (place("A"), place("B"));
        let covers = |e: &Editor, p: [f32; 2]| {
            let [w, h] = e.photo.unwrap().px.map(|n| n as f32);
            let k = w.max(h);
            let l = e.clicked().unwrap();
            let Area::Brush(s) = &l.parts[0].area else { panic!() };
            s.iter().flat_map(|s| &s.dabs).any(|d| ((d[0] - p[0]) * w).hypot((d[1] - p[1]) * h) <= d[2] * k)
        };
        wait(&mut e, |e| e.after.is_some());
        e.take(Tool::Thing);
        e.seek(a, true);
        wait(&mut e, |e| !e.seeking);
        assert!(e.tool == Tool::Thing && covers(&e, a) && !covers(&e, b));
        e.settle();
        e.correct(b, true);
        wait(&mut e, |e| !e.seeking);
        assert!(covers(&e, a) && covers(&e, b) && e.look.locals.len() == 1);
        e.settle();
        e.correct(b, false);
        wait(&mut e, |e| !e.seeking);
        assert!(covers(&e, a) && !covers(&e, b) && e.look.locals.len() == 1);
        e.settle();
        // After an undo the clicks no longer fit, the next one starts a new layer.
        e.undo();
        assert!(e.clicked().is_none() && e.look.locals.len() == 1);
    }

    #[test]
    fn steps_back_and_forward() {
        let mut e = editor();
        e.look.exposure = 1.0;
        e.settle();
        e.add_layer(Kind::Line.start(), "Gradient");
        e.settle();
        e.layer_mut().unwrap().look.contrast = 0.3;
        // An unfinished change is undone too.
        e.undo();
        assert_eq!(e.layer().unwrap().look.contrast, 0.0);
        e.undo();
        assert!(e.look.locals.is_empty() && e.chosen.is_none() && e.look.exposure == 1.0);
        e.undo();
        assert!(e.look == Look::default() && !e.can_undo());
        (0..5).for_each(|_| e.redo());
        assert!(e.look.locals[0].look.contrast == 0.3 && !e.can_redo());
        e.undo();
        e.look.exposure = 2.0;
        e.settle();
        assert!(!e.can_redo(), "a new change discards what was undone");
    }

    #[test]
    fn worker_draws_heals_and_zooms() {
        let mut e = editor();
        wait(&mut e, |e| e.waits.is_none() && e.after.is_some());
        assert!(e.hist.as_ref().unwrap().iter().flatten().any(|v| *v > 0.5));
        // Overexposure is a separate picture on top, the finished photo under it stays clean.
        e.look.exposure = 4.0;
        e.prefs.warn = [false, true];
        wait(&mut e, |e| e.waits.is_none() && e.lost.is_some());
        assert!(e.share[1] > 0.1 && e.drawn.as_ref().is_some_and(|d| d.1));
        e.add_layer(Kind::Light.start(), "Jas");
        wait(&mut e, |e| e.waits.is_none() && e.lost.is_none());
        e.remove_layer(0);
        e.prefs.warn = [false; 2];
        e.look = Look::default();
        e.settled = Look::default();
        wait(&mut e, |e| e.waits.is_none() && e.drawn.as_ref().is_some_and(|d| d.0 == e.look));
        let dabs = vec![[0.5, 0.5, 0.04, 1.0], [0.52, 0.5, 0.04, 1.0]];
        let s = Spot::new(Paint { value: 1.0, flow: 1.0, dabs });
        let guess = s.shift;
        Arc::make_mut(&mut e.look.spots).push(s);
        e.settle();
        wait(&mut e, |e| e.waits.is_none() && e.drawn.as_ref().is_some_and(|d| d.0 == e.look));
        assert!(e.look.spots[0].shift != guess, "the source for Lightroom should be found");
        e.undo();
        assert!(e.look.spots.is_empty() && !e.can_undo(), "a found source is not a step of its own");
        // Zooming in requests full resolution and a sharp cutout.
        e.look_at(Some([0.4, 0.4, 0.6, 0.6]), &egui::Context::default());
        wait(&mut e, |e| e.waits.is_none() && e.detail.is_some());
        let d = e.detail.as_ref().unwrap();
        assert!(d.part[0] <= 0.4 && d.part[2] >= 0.6 && d.part[2] < 0.8);
        e.pick([0.5, 0.2]);
        e.look_at(None, &egui::Context::default());
        wait(&mut e, |e| e.waits.is_none() && e.detail.is_none());
        assert!(e.look.colors.len() == 1 || e.news.is_some());
    }

    #[test]
    fn tools_find_their_shape() {
        let mut e = editor();
        e.add_layer(Kind::Brush.start(), "Brush");
        assert_eq!(e.tool, Tool::Brush);
        e.take(Tool::Eraser);
        assert_eq!(e.chosen, Some(0), "the eraser stays on the selected layer");
        e.take(Tool::Line);
        assert_eq!(e.chosen, None, "a gradient must not remake a brush layer");
        e.add_layer(Kind::Line.start(), "Gradient");
        e.add_layer(Kind::Line.start(), "Gradient");
        assert_eq!(e.look.locals[2].name, "Gradient 2");
        e.choose(Some(1));
        assert_eq!((e.tool, e.part_of), (Tool::Line, 0));
        e.duplicate_layer(1);
        assert_eq!(e.look.locals.len(), 4);
        e.remove_layer(0);
        assert_eq!((e.look.locals.len(), e.chosen), (3, None));
    }

    /// Red shows when the selection must be seen and disappears when the result must be seen.
    #[test]
    fn red_comes_and_goes() {
        let mut e = editor();
        e.add_layer(Kind::Light.start(), "Jas");
        e.watch_sliders();
        assert!(e.show_mask && e.untouched());
        e.layer_mut().unwrap().look.exposure = 1.0;
        e.watch_sliders();
        assert!(!e.show_mask, "a slider shows the result");
        e.take(Tool::Eraser);
        assert!(e.show_mask, "the selection is visible while erasing");
        e.flip_mask();
        e.take(Tool::Brush);
        assert!(!e.show_mask, "whoever turns it off while drawing does not get it back");
        e.take(Tool::Hand);
        e.flip_mask();
        e.layer_mut().unwrap().look.exposure = 2.0;
        e.watch_sliders();
        assert!(e.show_mask, "turned on by hand it stays");
        e.choose(None);
        assert!(!e.show_mask);
        e.take(Tool::Eraser);
        assert_eq!(e.chosen, Some(0), "erasing takes from the last layer");
        assert_eq!(e.shape_tool(), Tool::Hand);
        e.add_layer(Kind::Line.start(), "Gradient");
        assert_eq!((e.tool, e.shape_tool()), (Tool::Line, Tool::Line));
    }
}
