//! Edits and stars saved with the photo the same way Lightroom does it:
//! a RAW has an .xmp file next to it, JPG, TIFF, DNG and PNG get the settings written inside.

use crate::lang::{mark, tr, trf};
use crate::color::{self, Swatch};
use crate::decode::{Decoded, Kind};
use crate::detail::{self, Fine};
use crate::disk::{self, Reader};
use crate::edit::{Base, Extra, Facts, Look, WHOLE};
use crate::embed;
use crate::film::{self, Film, Match};
use crate::mask::{Area, Local, Part, Sliders, Stroke};
use crate::rating;
use crate::retouch::{self, Spot};
use crate::scan::{self, Item, Side, hash};
use crate::xmp::{BLESK, CRS, DC, Doc, Node, PHOTOSHOP, TIFF, XAP};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub look: Look,
    /// Stars written with the photo.
    pub stars: Option<u8>,
    /// Color label; zero when the file has none or an unknown one.
    pub label: Option<u8>,
    /// What Lightroom did in the photo and Blesk cannot show.
    pub hidden: Vec<&'static str>,
    /// Other looks of the photo a person put aside.
    pub versions: Arc<Vec<Version>>,
    /// Keywords and the description, as any program knows them.
    pub words: Arc<Vec<String>>,
    pub caption: String,
}

/// A look kept under a name, written in the photo's own settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub name: String,
    pub look: Look,
}

// ---------------------------------------------------------------- XMP → sliders

const SLIDERS: [&str; 14] = [
    "Contrast2012", "Highlights2012", "Shadows2012", "Whites2012", "Blacks2012", "Texture", "Clarity2012",
    "Dehaze", "Vibrance", "Saturation", "PostCropVignetteAmount", "PerspectiveVertical", "PerspectiveHorizontal",
    "LensManualDistortionAmount",
];

fn slider(l: &mut Look, i: usize) -> &mut f32 {
    match i {
        0 => &mut l.contrast,
        1 => &mut l.highlights,
        2 => &mut l.shadows,
        3 => &mut l.whites,
        4 => &mut l.blacks,
        5 => &mut l.texture,
        6 => &mut l.clarity,
        7 => &mut l.dehaze,
        8 => &mut l.vibrance,
        9 => &mut l.saturation,
        10 => &mut l.vignette,
        11 => &mut l.shape.persp_v,
        12 => &mut l.shape.persp_h,
        _ => &mut l.shape.distortion,
    }
}

const COLORS: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];

fn number(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn yes(s: Option<String>) -> bool {
    s.is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1")
}

pub fn read(d: &Doc, raw: bool) -> Settings {
    let get = |n: &str| d.get(CRS, n);
    let num = |n: &str| get(n).and_then(|s| number(&s)).unwrap_or(0.0);
    let stars = d.get(XAP, "Rating").and_then(|s| number(&s)).map(|n| n.clamp(0.0, 5.0) as u8);
    let label = Some(d.get(XAP, "Label").map_or(0, |s| rating::label_from(&s)));
    let mut out = Settings { stars, label, versions: Arc::new(versions(d, raw)), ..Settings::default() };
    out.words = Arc::new(d.list(DC, "subject").unwrap_or_default().into_iter().filter(|w| !w.is_empty()).collect());
    out.caption = d.list(DC, "description").and_then(|l| l.into_iter().next()).or_else(|| d.get(DC, "description")).unwrap_or_default();
    let turn = d.get(TIFF, "Orientation").and_then(|s| number(&s)).map_or(0, |n| n as u16);
    out.look.shape.orientation = if turn <= 8 { turn } else { 0 };
    // An exported photo already has the edits in it, they must not be applied a second time.
    if yes(get("AlreadyApplied")) || get("HasSettings").is_some_and(|s| s.eq_ignore_ascii_case("false")) {
        return out;
    }
    let l = &mut out.look;
    for (i, name) in SLIDERS.iter().enumerate() {
        *slider(l, i) = (num(name) / 100.0).clamp(-1.0, 1.0);
    }
    l.exposure = num("Exposure2012").clamp(-10.0, 10.0);
    if get("Exposure2012").is_none() && get("Exposure").is_some() {
        // Older versions of Lightroom (before 2012) had different sliders.
        let or = |n: &str, d: f32| get(n).and_then(|s| number(&s)).unwrap_or(d);
        l.exposure = num("Exposure") + (or("Brightness", 50.0) - 50.0) / 100.0;
        l.contrast = ((or("Contrast", 25.0) - 25.0) / 100.0).clamp(-1.0, 1.0);
        l.shadows = (num("FillLight") / 100.0).clamp(0.0, 1.0);
        l.highlights = (-num("HighlightRecovery") / 100.0).clamp(-1.0, 0.0);
        l.blacks = ((5.0 - or("Shadows", 5.0)) / 50.0).clamp(-1.0, 1.0);
        l.clarity = (num("Clarity") / 100.0).clamp(-1.0, 1.0);
    }
    if raw {
        let shot = get("WhiteBalance").is_none_or(|w| w == "As Shot");
        let k = num("Temperature");
        l.white = (!shot && k > 0.0).then(|| [k, num("Tint")]);
    } else {
        l.temperature = (num("IncrementalTemperature") / 100.0).clamp(-1.0, 1.0);
        l.tint = (num("IncrementalTint") / 100.0).clamp(-1.0, 1.0);
    }
    let s = &mut l.shape;
    s.rotate = num("PerspectiveRotate");
    s.scale = (get("PerspectiveScale").and_then(|v| number(&v)).unwrap_or(100.0) / 100.0).clamp(0.2, 3.0);
    s.shift = [num("PerspectiveX"), num("PerspectiveY")];
    if yes(get("HasCrop")) {
        let at = |n: &str, d: f32| get(n).and_then(|v| number(&v)).unwrap_or(d);
        let c = [at("CropLeft", 0.0), at("CropTop", 0.0), at("CropRight", 1.0), at("CropBottom", 1.0)];
        if c[2] > c[0] && c[3] > c[1] && c.iter().all(|v| (-1.0..=2.0).contains(v)) {
            s.crop = c;
            s.angle = num("CropAngle").clamp(-45.0, 45.0);
        }
    }
    l.fine = fine(d, raw);
    let x = extra(d);
    l.extra = (x != Extra::default()).then(|| Arc::new(x));
    l.locals = Arc::new(locals(d));
    l.colors = Arc::new(colors(d));
    l.spots = Arc::new(spots(d));
    l.camera = d.get(BLESK, "CameraColors").filter(|_| raw).and_then(|t| Match::parse(&t)).map(Arc::new);
    l.film = d.get(BLESK, "Film").filter(|n| !n.is_empty()).map(|n| {
        let k = d.get(BLESK, "FilmAmount").and_then(|s| number(&s)).unwrap_or(100.0);
        Film { name: n.into(), strength: (k / 100.0).clamp(0.0, 1.0) }
    });

    let on = |n: &str| num(n) != 0.0;
    let h = &mut out.hidden;
    for (is, what) in [
        (l.locals.iter().any(|l| l.foreign && l.on), mark("masks selected by AI or by color")),
        (l.spots.iter().any(|s| s.kind == retouch::Kind::Other) || (l.spots.is_empty() && d.has(CRS, "RetouchInfo")), mark("retouching")),
        (on("LensProfileEnable"), mark("lens profile")),
        (on("PerspectiveUpright"), mark("automatic perspective")),
        (d.node(CRS, "LensBlur").is_some_and(|n| yes(d.full(CRS, "Active").and_then(|a| n.prop(&a)))), mark("background blur")),
        (on("HDREditMode"), "HDR"),
    ] {
        if is {
            h.push(what);
        }
    }
    out
}

/// A look as a text of its own, in the same form as next to a RAW.
pub fn pack(l: &Look, raw: bool) -> Doc {
    let mut d = Doc::blank();
    write(&mut d, &Look::default(), l, raw, &Facts::default());
    if l.shape.orientation == 0 {
        d.remove(TIFF, "Orientation");
    }
    d
}

pub fn unpack(text: &str, raw: bool) -> Option<Look> {
    Some(read(&Doc::parse(text)?, raw).look)
}

/// Each version is a line with the name and then its settings.
fn versions(d: &Doc, raw: bool) -> Vec<Version> {
    let all = d.list(BLESK, "Versions").unwrap_or_default();
    let one = |t: &String| {
        let (name, text) = t.split_once('\n')?;
        Some(Version { name: name.to_owned(), look: unpack(text, raw)? })
    };
    all.iter().filter_map(one).collect()
}

/// Lightroom starts a RAW with some sharpening and color noise reduction. macOS does its share when developing,
/// so only what is above that start counts.
fn start(raw: bool) -> [f32; 2] {
    if raw { [40.0, 25.0] } else { [0.0; 2] }
}

fn fine(d: &Doc, raw: bool) -> Fine {
    let or = |n: &str, v: f32| d.get(CRS, n).and_then(|s| number(&s)).unwrap_or(v);
    let [sharp, color] = start(raw);
    let above = |v: f32, from: f32, to: f32| ((v - from) / (to - from)).clamp(0.0, 1.0);
    Fine {
        sharp: above(or("Sharpness", sharp), sharp, 150.0),
        radius: or("SharpenRadius", 1.0).clamp(0.5, 3.0),
        edges: above(or("SharpenEdgeMasking", 0.0), 0.0, 100.0),
        noise: above(or("LuminanceSmoothing", 0.0), 0.0, 100.0),
        color: above(or("ColorNoiseReduction", color), color, 100.0),
        grain: above(or("GrainAmount", 0.0), 0.0, 100.0),
        size: above(or("GrainSize", 25.0), 0.0, 100.0),
    }
}

fn write_fine(d: &mut Doc, old: &Fine, new: &Fine, raw: bool) {
    let [sharp, color] = start(raw);
    let mut put = |changed: bool, n: &str, v: f32| {
        if changed {
            d.set(CRS, n, &format!("{}", v.round() as i32));
        }
    };
    put(old.sharp != new.sharp, "Sharpness", sharp + new.sharp * (150.0 - sharp));
    put(old.edges != new.edges, "SharpenEdgeMasking", new.edges * 100.0);
    put(old.noise != new.noise, "LuminanceSmoothing", new.noise * 100.0);
    put(old.color != new.color, "ColorNoiseReduction", color + new.color * (100.0 - color));
    put(old.grain != new.grain, "GrainAmount", new.grain * 100.0);
    put(old.size != new.size || (old.grain == 0.0 && new.grain > 0.0), "GrainSize", new.size * 100.0);
    if old.radius != new.radius || (old.sharp == 0.0 && new.sharp > 0.0) {
        d.set(CRS, "SharpenRadius", &format!("{:+.1}", new.radius));
    }
}

fn extra(d: &Doc) -> Extra {
    let get = |n: &str| d.get(CRS, n);
    let or = |n: &str, v: f32| get(n).and_then(|s| number(&s)).unwrap_or(v);
    let part = |n: &str| (or(n, 0.0) / 100.0).clamp(-1.0, 1.0);
    let gray = yes(get("ConvertToGrayscale"));
    let mut x = Extra { gray, ..Extra::default() };
    for (i, c) in COLORS.iter().enumerate() {
        x.bands[2][i] = part(&if gray { format!("GrayMixer{c}") } else { format!("LuminanceAdjustment{c}") });
        if !gray {
            x.bands[0][i] = part(&format!("HueAdjustment{c}"));
            x.bands[1][i] = part(&format!("SaturationAdjustment{c}"));
        }
    }
    x.grade = [
        [or("SplitToningShadowHue", 0.0), part("SplitToningShadowSaturation"), part("ColorGradeShadowLum")],
        [or("ColorGradeMidtoneHue", 0.0), part("ColorGradeMidtoneSat"), part("ColorGradeMidtoneLum")],
        [or("SplitToningHighlightHue", 0.0), part("SplitToningHighlightSaturation"), part("ColorGradeHighlightLum")],
        [or("ColorGradeGlobalHue", 0.0), part("ColorGradeGlobalSat"), part("ColorGradeGlobalLum")],
    ];
    // A hue alone without saturation does nothing.
    x.grade.iter_mut().filter(|g| g[1] == 0.0).for_each(|g| g[0] = 0.0);
    if x.grade != [[0.0; 3]; 4] {
        x.balance = part("SplitToningBalance");
    }
    x.zones = ["Shadows", "Darks", "Lights", "Highlights"].map(|n| part(&format!("Parametric{n}")));
    if x.zones != [0.0; 4] {
        x.splits = [("Shadow", 25.0), ("Midtone", 50.0), ("Highlight", 75.0)]
            .map(|(n, v)| (or(&format!("Parametric{n}Split"), v) / 100.0).clamp(0.05, 0.95));
    }
    let new = d.has(CRS, "ToneCurvePV2012");
    for (i, c) in ["", "Red", "Green", "Blue"].iter().enumerate() {
        let name = if new { format!("ToneCurvePV2012{c}") } else { format!("ToneCurve{c}") };
        let points: Vec<[f32; 2]> = d
            .list(CRS, &name)
            .unwrap_or_default()
            .iter()
            .filter_map(|p| {
                let (a, b) = p.split_once(',')?;
                Some([number(a)? / 255.0, number(b)? / 255.0])
            })
            .collect();
        // A straight line changes nothing and is not worth computing.
        if points.iter().any(|p| p[0] != p[1]) {
            x.curves[i] = points;
        }
    }
    x
}

/// Picked colors. Lightroom writes an empty choice as all −1, that one is skipped.
fn colors(d: &Doc) -> Vec<Swatch> {
    let more = d.list(CRS, "ColorVariance").unwrap_or_default();
    let list = d.list(CRS, "PointColors").unwrap_or_default();
    list.iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let v: Vec<f32> = t.split([',', ' ']).filter_map(number).collect();
            let v: [f32; 19] = v.try_into().ok()?;
            let four = |i: usize| [v[i], v[i + 1], v[i + 2], v[i + 3]];
            let s = Swatch {
                at: [v[0], v[1], v[2]],
                shift: [v[3], v[4], v[5]].map(|x| x.clamp(-1.0, 1.0)),
                range: v[6].clamp(0.0, 1.0),
                hue: four(7),
                sat: four(11),
                lum: four(15),
                variance: more.get(i).and_then(|t| number(t)).unwrap_or(0.0).clamp(-1.0, 1.0),
            };
            let rising = |r: [f32; 4]| r.windows(2).all(|w| w[0] <= w[1]);
            ((0.0..6.0).contains(&s.at[0]) && s.at[1] >= 0.0 && rising(s.hue) && rising(s.sat) && rising(s.lum)).then_some(s)
        })
        .take(color::MOST)
        .collect()
}

/// A mark in a field Lightroom leaves alone: Blesk made the spot and nobody has moved the source
/// since. Without it, it is an ordinary repair with one source.
/// Marks a thing moved from elsewhere in the place where smart replacements keep their variant.
const MOVED: u32 = 1000;

fn seed(x: &str, y: &str, variant: u32) -> String {
    let n = match variant {
        0 => hash(&[b"blesk", x.as_bytes(), y.as_bytes()]),
        v => hash(&[b"blesk", x.as_bytes(), y.as_bytes(), &v.to_le_bytes()]),
    };
    (n % 900_000_000 + 100_000_000).to_string()
}

fn spots(d: &Doc) -> Vec<Spot> {
    use retouch::Kind;
    let name = |s: &str| d.full(CRS, s).unwrap_or_default();
    let Some(list) = d.node(CRS, "RetouchAreas") else { return Vec::new() };
    let one = |(i, n): (usize, &Node)| {
        let get = |s: &str| n.prop(&name(s));
        let num = |s: &str| get(s).and_then(|t| number(&t));
        let mut strokes = Vec::new();
        for m in n.child(&name("Masks")).map(Node::items).unwrap_or_default() {
            let at = |s: &str| m.prop(&name(s)).and_then(|t| number(&t));
            match m.prop(&name("What")).as_deref() {
                Some("Mask/Paint") => strokes.push(stroke(d, m)),
                Some("Mask/Ellipse") => {
                    if let (Some(x), Some(y), Some(r)) = (at("X"), at("Y"), at("SizeX")) {
                        strokes.push(Stroke { value: 1.0, flow: 1.0, dabs: vec![[x, y, r, 1.0]] });
                    }
                }
                _ => {}
            }
        }
        let first = strokes.iter().find_map(|s| s.dabs.first()).copied();
        let from = get("SourceX").zip(get("OffsetY"));
        let variant = from.as_ref().zip(get("Seed")).and_then(|((x, y), s)| (0..retouch::ALL).find(|v| seed(x, y, *v) == s));
        let moved = from.as_ref().zip(get("Seed")).is_some_and(|((x, y), s)| seed(x, y, MOVED) == s);
        let ours = variant.is_some() || moved;
        let shift = match (num("SourceX").zip(num("OffsetY")), first) {
            (Some((x, y)), Some(f)) => Some([x - f[0], y - f[1]]),
            _ => None,
        };
        let kind = match (get("SpotType").as_deref(), shift) {
            _ if first.is_none() => Kind::Other,
            (Some("heal"), Some(_)) if variant.is_some() => Kind::Smart,
            (Some("heal") | None, Some(_)) => Kind::Heal,
            (Some("clone"), Some(_)) => Kind::Clone,
            // Only Lightroom has the replacement itself; Blesk makes its own for the same place.
            (Some("heal_patchmatch"), _) => Kind::Smart,
            _ => Kind::Other,
        };
        Spot {
            kind,
            strokes: Arc::new(strokes),
            shift: shift.unwrap_or_default(),
            feather: num("Feather").unwrap_or(0.2).clamp(0.0, 1.0),
            opacity: num("Opacity").unwrap_or(1.0).clamp(0.0, 1.0),
            origin: Some(i),
            foreign: !ours,
            variant: variant.unwrap_or(0),
            moved,
        }
    };
    list.items().into_iter().enumerate().map(one).collect()
}

const LOCAL: [&str; 12] = [
    "LocalContrast2012", "LocalHighlights2012", "LocalShadows2012", "LocalWhites2012", "LocalBlacks2012",
    "LocalTemperature", "LocalTint", "LocalSaturation", "LocalTexture", "LocalClarity2012", "LocalDehaze",
    "LocalToningSaturation",
];

fn local_slider(s: &mut Sliders, i: usize) -> &mut f32 {
    match i {
        0 => &mut s.contrast,
        1 => &mut s.highlights,
        2 => &mut s.shadows,
        3 => &mut s.whites,
        4 => &mut s.blacks,
        5 => &mut s.temperature,
        6 => &mut s.tint,
        7 => &mut s.saturation,
        8 => &mut s.texture,
        9 => &mut s.clarity,
        10 => &mut s.dehaze,
        _ => &mut s.toning[1],
    }
}

fn locals(d: &Doc) -> Vec<Local> {
    let mut out = Vec::new();
    for (list, new) in [
        ("MaskGroupBasedCorrections", true),
        ("GradientBasedCorrections", false),
        ("CircularGradientBasedCorrections", false),
        ("PaintBasedCorrections", false),
    ] {
        let Some(n) = d.node(CRS, list) else { continue };
        for (i, c) in n.items().into_iter().enumerate() {
            let mut l = local(d, c);
            l.origin = new.then_some(i);
            l.old |= !new;
            if l.name.is_empty() {
                l.name = trf("Mask {}", &[&(out.len() + 1)]);
            }
            out.push(l);
        }
    }
    out
}

fn local(d: &Doc, n: &Node) -> Local {
    let name = |s: &str| d.full(CRS, s).unwrap_or_default();
    let text = |s: &str| n.prop(&name(s));
    let num = |s: &str, v: f32| text(s).and_then(|t| number(&t)).unwrap_or(v);
    let mut l = Local {
        name: text("CorrectionName").unwrap_or_default(),
        on: text("CorrectionActive").is_none_or(|t| t.eq_ignore_ascii_case("true")),
        amount: num("CorrectionAmount", 1.0).clamp(0.0, 2.0),
        parts: Vec::new(),
        look: Sliders::default(),
        origin: None,
        foreign: false,
        old: false,
    };
    l.look.exposure = (num("LocalExposure2012", 0.0) * 4.0).clamp(-8.0, 8.0);
    for (i, s) in LOCAL.iter().enumerate() {
        *local_slider(&mut l.look, i) = num(s, 0.0).clamp(-1.0, 1.0);
    }
    l.look.toning[0] = if l.look.toning[1] == 0.0 { 0.0 } else { num("LocalToningHue", 0.0) };
    l.look.hue = num("LocalHue", 0.0).clamp(-1.0, 1.0) * 180.0;
    // Blesk does not compute curves and point colors of a mask.
    l.foreign = ["MainCurve", "RedCurve", "GreenCurve", "BlueCurve", "LocalPointColors"]
        .iter()
        .any(|c| n.child(&name(c)).is_some_and(|c| c.items().len() > 2));
    for m in n.child(&name("CorrectionMasks")).map(Node::items).unwrap_or_default() {
        let get = |s: &str| m.prop(&name(s));
        if get("MaskActive").is_some_and(|t| t.eq_ignore_ascii_case("false")) {
            l.old = true;
            continue;
        }
        match part(d, m) {
            Some(p) => l.parts.push(p),
            None => l.foreign = true,
        }
    }
    // Older masks had the brightness range as a limit of the whole edit.
    if let Some(r) = n.child(&name("CorrectionRangeMask")) {
        let v = |s: &str, d: f32| r.prop(&name(s)).and_then(|t| number(&t)).unwrap_or(d);
        match v("Type", 0.0) as i32 {
            0 => {}
            2 => {
                let (a, b, f) = (v("LumMin", 0.0), v("LumMax", 1.0), v("LumFeather", 0.5) * 0.5);
                let area = Area::Light([a - f, a, b, b + f]);
                l.parts.push(Part { area, inverted: !yes(r.prop(&name("Invert"))), value: 0.0 });
            }
            _ => l.foreign = true,
        }
    }
    l
}

fn part(d: &Doc, m: &Node) -> Option<Part> {
    let name = |s: &str| d.full(CRS, s).unwrap_or_default();
    let get = |s: &str| m.prop(&name(s));
    let num = |s: &str, v: f32| get(s).and_then(|t| number(&t)).unwrap_or(v);
    let mut inverted = yes(get("MaskInverted"));
    let less = get("MaskValue").is_none() && num("MaskBlendMode", 0.0) != 0.0;
    let value = if less { 0.0 } else { num("MaskValue", 1.0).clamp(0.0, 1.0) };
    let area = match get("What")?.as_str() {
        "Mask/Gradient" | "Mask/LinearGradient" => Area::Line {
            zero: [num("ZeroX", 0.0), num("ZeroY", 0.0)],
            full: [num("FullX", 0.0), num("FullY", 1.0)],
        },
        "Mask/CircularGradient" => {
            if get("MaskInverted").is_none() {
                // Before version 11 a circle worked inwards only when it was "inverted".
                inverted = !yes(get("Flipped"));
            }
            Area::Round {
                rect: [num("Left", 0.0), num("Top", 0.0), num("Right", 1.0), num("Bottom", 1.0)],
                angle: num("Angle", 0.0),
                feather: (num("Feather", 50.0) / 100.0).clamp(0.0, 1.0),
            }
        }
        "Mask/Paint" => {
            let s = stroke(d, m);
            return Some(Part { area: Area::Brush(Arc::new(vec![Stroke { value: 1.0, ..s }])), inverted, value });
        }
        "Mask/Aggregate" => {
            let all = m.child(&name("Masks"))?.items();
            let paint = |n: &&Node| n.prop(&name("What")).as_deref() == Some("Mask/Paint");
            if !all.iter().all(paint) {
                return None;
            }
            Area::Brush(Arc::new(all.into_iter().map(|n| stroke(d, n)).collect()))
        }
        "Mask/RangeMask" => {
            let r = m.child(&name("CorrectionRangeMask"))?;
            let v: Vec<f32> = r.prop(&name("LumRange"))?.split_whitespace().filter_map(number).collect();
            inverted ^= yes(r.prop(&name("Invert")));
            Area::Light(v.try_into().ok()?)
        }
        _ => return None,
    };
    Some(Part { area, inverted, value })
}

fn stroke(d: &Doc, n: &Node) -> Stroke {
    let name = |s: &str| d.full(CRS, s).unwrap_or_default();
    let num = |s: &str, v: f32| n.prop(&name(s)).and_then(|t| number(&t)).unwrap_or(v);
    let (mut r, mut hard) = (num("Radius", 0.05), num("CenterWeight", 0.0));
    let mut dabs = Vec::new();
    for t in n.child(&name("Dabs")).map(Node::items).unwrap_or_default().into_iter().filter_map(Node::text) {
        let mut p = t.split_whitespace();
        let kind = p.next();
        let v: Vec<f32> = p.filter_map(number).collect();
        match (kind, v.as_slice()) {
            (Some("d" | "m"), [x, y, ..]) => dabs.push([*x, *y, r, hard]),
            (Some("r"), [v, ..]) => r = *v,
            (Some("h"), [v, ..]) => hard = *v,
            _ => {}
        }
    }
    Stroke { value: num("MaskValue", 1.0).clamp(0.0, 1.0), flow: num("Flow", 1.0).clamp(0.0, 1.0), dabs }
}

// ---------------------------------------------------------------- sliders → XMP

fn whole(v: f32) -> String {
    let n = (v * 100.0).round() as i32;
    if n == 0 { "0".into() } else { format!("{n:+}") }
}

fn real(v: f32) -> String {
    let t = format!("{v:.6}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0".into() } else { t.to_owned() }
}

fn stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both addresses are valid during the call.
    let tm = unsafe {
        libc::localtime_r(&t, tm.as_mut_ptr());
        tm.assume_init()
    };
    let z = tm.tm_gmtoff / 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec,
        if z < 0 { '-' } else { '+' }, z.abs() / 60, z.abs() % 60
    )
}

pub fn new_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let half = |salt: u8| hash(&[&t.to_le_bytes(), &n.to_le_bytes(), &std::process::id().to_le_bytes(), &[salt]]);
    format!("{:016X}{:016X}", half(1), half(2))
}

/// Writes into the document only what has changed since `old`.
fn write(d: &mut Doc, old: &Look, new: &Look, raw: bool, facts: &Facts) {
    if yes(d.get(CRS, "AlreadyApplied")) {
        // An exported photo carries the settings of the original RAW, they do not apply to the photo itself.
        d.clear(CRS);
    }
    // Old sliders (before 2012) are converted to the present ones at the first change.
    let ancient = d.get(CRS, "Exposure2012").is_none() && d.get(CRS, "Exposure").is_some();
    if ancient {
        for k in ["Exposure", "Brightness", "Contrast", "FillLight", "HighlightRecovery", "Shadows", "Clarity"] {
            d.remove(CRS, k);
        }
        d.remove(CRS, "ProcessVersion");
    }
    let fresh = d.get(CRS, "ProcessVersion").is_none();
    if fresh {
        for (k, v) in [("Version", "14.0"), ("ProcessVersion", "11.0"), ("WhiteBalance", "As Shot"), ("Exposure2012", "0.00")] {
            d.set(CRS, k, v);
        }
        SLIDERS.iter().for_each(|n| d.set(CRS, n, "0"));
        if raw && !ancient {
            // Sharpening and noise reduction a RAW has in Lightroom without edits.
            for (k, v) in [
                ("Sharpness", "40"), ("SharpenRadius", "+1.0"), ("SharpenDetail", "25"), ("SharpenEdgeMasking", "0"),
                ("LuminanceSmoothing", "0"), ("ColorNoiseReduction", "25"), ("ColorNoiseReductionDetail", "50"),
                ("ColorNoiseReductionSmoothness", "50"),
            ] {
                d.set(CRS, k, v);
            }
        }
        d.set(CRS, "ToneCurveName2012", "Linear");
    }
    d.set(CRS, "HasSettings", "True");
    d.set(CRS, "AlreadyApplied", "False");
    let (mut was, mut now) = (old.clone(), new.clone());
    for (i, name) in SLIDERS.iter().enumerate() {
        let v = *slider(&mut now, i);
        if fresh || *slider(&mut was, i) != v {
            d.set(CRS, name, &whole(v));
        }
    }
    if fresh || old.exposure != new.exposure {
        let e = new.exposure;
        d.set(CRS, "Exposure2012", &if e.abs() < 0.005 { "0.00".into() } else { format!("{e:+.2}") });
    }
    if raw && (fresh || old.white != new.white) {
        match new.white {
            Some([k, tint]) => {
                d.set(CRS, "WhiteBalance", "Custom");
                d.set(CRS, "Temperature", &format!("{}", (k / 50.0).round() as i32 * 50));
                d.set(CRS, "Tint", &whole(tint / 100.0));
            }
            None => {
                d.set(CRS, "WhiteBalance", "As Shot");
                d.remove(CRS, "Temperature");
                d.remove(CRS, "Tint");
            }
        }
    }
    if !raw && (fresh || [old.temperature, old.tint] != [new.temperature, new.tint]) {
        let zero = new.temperature == 0.0 && new.tint == 0.0;
        d.set(CRS, "WhiteBalance", if zero { "As Shot" } else { "Custom" });
        d.set(CRS, "IncrementalTemperature", &whole(new.temperature));
        d.set(CRS, "IncrementalTint", &whole(new.tint));
    }
    let s = &new.shape;
    if fresh || (old.shape.crop, old.shape.angle) != (s.crop, s.angle) {
        for (k, v) in ["CropLeft", "CropTop", "CropRight", "CropBottom"].iter().zip(s.crop) {
            d.set(CRS, k, &real(v));
        }
        d.set(CRS, "CropAngle", &real(s.angle));
        d.set(CRS, "HasCrop", if s.crop != WHOLE || s.angle != 0.0 { "True" } else { "False" });
        if d.get(CRS, "CropConstrainToWarp").is_none() {
            d.set(CRS, "CropConstrainToWarp", "0");
        }
    }
    if (old.shape.rotate, old.shape.scale, old.shape.shift) != (s.rotate, s.scale, s.shift) {
        d.set(CRS, "PerspectiveRotate", &real(s.rotate));
        d.set(CRS, "PerspectiveScale", &format!("{}", (s.scale * 100.0).round() as i32));
        d.set(CRS, "PerspectiveX", &real(s.shift[0]));
        d.set(CRS, "PerspectiveY", &real(s.shift[1]));
    }
    d.set(TIFF, "Orientation", &s.shown(facts.orientation).to_string());
    write_fine(d, &old.fine, &new.fine, raw);
    if old.camera != new.camera {
        match &new.camera {
            Some(m) => d.set(BLESK, "CameraColors", &m.text()),
            None => d.remove(BLESK, "CameraColors"),
        }
    }
    if old.film != new.film {
        match &new.film {
            Some(f) => {
                d.set(BLESK, "Film", &f.name);
                d.set(BLESK, "FilmAmount", &format!("{}", (f.strength * 100.0).round() as i32));
            }
            None => ["Film", "FilmAmount"].iter().for_each(|n| d.remove(BLESK, n)),
        }
    }
    if old.extra != new.extra {
        write_extra(d, old.extra.as_deref(), new.extra.as_deref());
    }
    if old.colors != new.colors {
        write_colors(d, &new.colors);
    }
    if old.spots != new.spots {
        write_spots(d, &old.spots, &new.spots);
    }
    if old.locals != new.locals {
        write_locals(d, &old.locals, &new.locals);
    }
}

fn write_list(d: &mut Doc, name: &str, lines: impl Iterator<Item = String>) {
    let (Some(c), Some(r)) = (d.full(CRS, ""), d.full(crate::xmp::RDF, "")) else { return };
    let items = lines.map(|t| Node::new(format!("{r}li")).saying(&t));
    let seq = Node::new(format!("{r}Seq")).holding(items);
    d.set_node(Node::new(format!("{c}{name}")).holding([seq]));
}

/// Curves, color bands and toning; only what has changed is written.
fn write_extra(d: &mut Doc, old: Option<&Extra>, new: Option<&Extra>) {
    let plain = Extra::default();
    let (old, new) = (old.unwrap_or(&plain), new.unwrap_or(&plain));
    let other = old.gray != new.gray;
    if other {
        d.set(CRS, "ConvertToGrayscale", if new.gray { "True" } else { "False" });
    }
    for (i, c) in COLORS.iter().enumerate() {
        let names = if new.gray { ["", "", "GrayMixer"] } else { ["HueAdjustment", "SaturationAdjustment", "LuminanceAdjustment"] };
        for (k, n) in names.iter().enumerate().filter(|(_, n)| !n.is_empty()) {
            if other || old.bands[k][i] != new.bands[k][i] {
                d.set(CRS, &format!("{n}{c}"), &whole(new.bands[k][i]));
            }
        }
    }
    if (old.grade, old.balance) != (new.grade, new.balance) {
        const GRADE: [[&str; 3]; 4] = [
            ["SplitToningShadowHue", "SplitToningShadowSaturation", "ColorGradeShadowLum"],
            ["ColorGradeMidtoneHue", "ColorGradeMidtoneSat", "ColorGradeMidtoneLum"],
            ["SplitToningHighlightHue", "SplitToningHighlightSaturation", "ColorGradeHighlightLum"],
            ["ColorGradeGlobalHue", "ColorGradeGlobalSat", "ColorGradeGlobalLum"],
        ];
        for (n, g) in GRADE.iter().zip(&new.grade) {
            d.set(CRS, n[0], &format!("{}", g[0].round() as i32));
            d.set(CRS, n[1], &format!("{}", (g[1] * 100.0).round() as i32));
            d.set(CRS, n[2], &whole(g[2]));
        }
        d.set(CRS, "SplitToningBalance", &whole(new.balance));
        if d.get(CRS, "ColorGradeBlending").is_none() {
            d.set(CRS, "ColorGradeBlending", "50");
        }
    }
    if (old.zones, old.splits) != (new.zones, new.splits) {
        for (n, v) in ["Shadows", "Darks", "Lights", "Highlights"].iter().zip(new.zones) {
            d.set(CRS, &format!("Parametric{n}"), &whole(v));
        }
    }
    if old.curves != new.curves {
        for (c, p) in ["", "Red", "Green", "Blue"].iter().zip(&new.curves) {
            let line = |p: &[f32; 2]| format!("{}, {}", (p[0] * 255.0).round() as i32, (p[1] * 255.0).round() as i32);
            let points = if p.is_empty() { vec!["0, 0".to_owned(), "255, 255".to_owned()] } else { p.iter().map(line).collect() };
            write_list(d, &format!("ToneCurvePV2012{c}"), points.into_iter());
        }
        let flat = new.curves.iter().all(Vec::is_empty);
        d.set(CRS, "ToneCurveName2012", if flat { "Linear" } else { "Custom" });
    }
}

fn write_colors(d: &mut Doc, new: &[Swatch]) {
    if new.is_empty() {
        d.remove(CRS, "PointColors");
        d.remove(CRS, "ColorVariance");
        return;
    }
    let line = |s: &Swatch| {
        let v = s.at.iter().chain(&s.shift).chain([&s.range]).chain(&s.hue).chain(&s.sat).chain(&s.lum);
        v.map(|v| format!("{v:.6}")).collect::<Vec<_>>().join(", ")
    };
    write_list(d, "PointColors", new.iter().map(line));
    write_list(d, "ColorVariance", new.iter().map(|s| real(s.variance)));
}

fn write_spots(d: &mut Doc, old: &[Spot], new: &[Spot]) {
    let (Some(c), Some(r)) = (d.full(CRS, ""), d.full(crate::xmp::RDF, "")) else { return };
    let had = d.node(CRS, "RetouchAreas").cloned();
    let mut items = Vec::new();
    for s in new {
        // A spot that has not changed stays exactly as Lightroom wrote it.
        let same = s.origin.filter(|_| old.contains(s)).and_then(|i| had.as_ref()?.items().get(i).map(|n| (*n).clone()));
        let n = same.unwrap_or_else(|| {
            let first = s.strokes.iter().find_map(|s| s.dabs.first()).copied().unwrap_or_default();
            let (x, y) = (real(first[0] + s.shift[0]), real(first[1] + s.shift[1]));
            let mut n = Node::new(format!("{r}Description"));
            let kind = if s.kind == retouch::Kind::Clone { "clone" } else { "heal" };
            for (k, v) in [
                ("SpotType", kind.to_owned()), ("SourceState", "sourceSetExplicitly".into()), ("Method", "gaussian".into()),
                ("SourceX", x.clone()), ("OffsetY", y.clone()), ("Opacity", real(s.opacity)), ("Feather", real(s.feather)),
            ] {
                n.put(&format!("{c}{k}"), &v);
            }
            if s.kind == retouch::Kind::Smart || s.moved {
                n.put(&format!("{c}Seed"), &seed(&x, &y, if s.kind == retouch::Kind::Smart { s.variant } else { MOVED }));
            }
            let list = Node::new(format!("{r}Seq")).holding(s.strokes.iter().map(|s| write_stroke(&c, &r, s)));
            n.holding([Node::new(format!("{c}Masks")).holding([list])])
        });
        items.push(if n.name.ends_with(":li") { n } else { Node::new(format!("{r}li")).holding([n]) });
    }
    // Otherwise the older list of round spots would show even what has already been cancelled.
    d.remove(CRS, "RetouchInfo");
    if items.is_empty() {
        d.remove(CRS, "RetouchAreas");
    } else {
        d.set_node(Node::new(format!("{c}RetouchAreas")).holding([Node::new(format!("{r}Seq")).holding(items)]));
    }
}

fn write_locals(d: &mut Doc, old: &[Local], new: &[Local]) {
    let (Some(c), Some(r)) = (d.full(CRS, ""), d.full(crate::xmp::RDF, "")) else { return };
    let name = "MaskGroupBasedCorrections";
    let had = d.node(CRS, name).cloned();
    let mut items = Vec::new();
    // An empty layer nothing was painted on is not saved.
    let empty = |l: &Local| l.parts.iter().all(|p| matches!(&p.area, Area::Brush(s) if s.is_empty()));
    for l in new.iter().filter(|l| l.origin.is_some() || !(l.old || empty(l))) {
        let from = l.origin.and_then(|i| had.as_ref()?.items().get(i).map(|n| (*n).clone()));
        let before = old.iter().find(|o| l.origin.is_some() && o.origin == l.origin);
        let mut n = from.unwrap_or_else(|| {
            Node::new(format!("{r}Description"))
                .with(format!("{c}What"), "Correction")
                .with(format!("{c}CorrectionSyncID"), &new_id())
        });
        if before != Some(l) {
            n.put(&format!("{c}CorrectionAmount"), &real(l.amount));
            n.put(&format!("{c}CorrectionActive"), if l.on { "true" } else { "false" });
            n.put(&format!("{c}CorrectionName"), &l.name);
            n.put(&format!("{c}LocalExposure2012"), &real(l.look.exposure / 4.0));
            let mut s = l.look;
            for (i, k) in LOCAL.iter().enumerate() {
                n.put(&format!("{c}{k}"), &real(*local_slider(&mut s, i)));
            }
            n.put(&format!("{c}LocalToningHue"), &real(s.toning[0]));
            n.put(&format!("{c}LocalHue"), &real(s.hue / 180.0));
            if before.is_none_or(|b| b.parts != l.parts) && !l.foreign && !l.old {
                let list = Node::new(format!("{r}Seq")).holding(l.parts.iter().enumerate().map(|(i, p)| write_part(&c, &r, i, p)));
                let key = format!("{c}CorrectionMasks");
                n.kids.retain(|k| !matches!(k, crate::xmp::Kid::Node(m) if m.name == key));
                n = n.holding([Node::new(key).holding([list])]);
            }
        }
        // The description belongs into a list item; if the item itself was one, it stays.
        items.push(if n.name.ends_with(":li") { n } else { Node::new(format!("{r}li")).holding([n]) });
    }
    if items.is_empty() {
        d.remove(CRS, name);
    } else {
        d.set_node(Node::new(format!("{c}{name}")).holding([Node::new(format!("{r}Seq")).holding(items)]));
    }
}

fn write_part(c: &str, r: &str, i: usize, p: &Part) -> Node {
    let less = p.value == 0.0;
    let common = |n: Node, what: &str, title: &str| {
        n.with(format!("{c}What"), what)
            .with(format!("{c}MaskActive"), "true")
            .with(format!("{c}MaskName"), &format!("{title} {}", i + 1))
            .with(format!("{c}MaskBlendMode"), if less { "1" } else { "0" })
            .with(format!("{c}MaskInverted"), if p.inverted { "true" } else { "false" })
            .with(format!("{c}MaskSyncID"), &new_id())
            .with(format!("{c}MaskValue"), &real(p.value))
    };
    let li = || Node::new(format!("{r}li"));
    let body = || Node::new(format!("{r}Description"));
    let with = |mut n: Node, list: &[(&str, String)]| {
        list.iter().for_each(|(k, v)| n.put(&format!("{c}{k}"), v));
        n
    };
    match &p.area {
        Area::Line { zero, full } => with(
            common(li(), "Mask/Gradient", tr("Linear gradient")),
            &[("ZeroX", real(zero[0])), ("ZeroY", real(zero[1])), ("FullX", real(full[0])), ("FullY", real(full[1]))],
        ),
        Area::Round { rect, angle, feather } => with(
            common(li(), "Mask/CircularGradient", tr("Radial gradient")),
            &[
                ("Top", real(rect[1])), ("Left", real(rect[0])), ("Bottom", real(rect[3])), ("Right", real(rect[2])),
                ("Angle", real(*angle)), ("Midpoint", "50".into()), ("Roundness", "0".into()),
                ("Feather", format!("{}", (feather * 100.0).round() as i32)),
                ("Flipped", if p.inverted { "false" } else { "true" }.into()), ("Version", "2".into()),
            ],
        ),
        Area::Light(v) => {
            let range = v.map(|x| format!("{:.6}", x.clamp(0.0, 1.0))).join(" ");
            let m = with(
                Node::new(format!("{c}CorrectionRangeMask")),
                &[
                    ("Version", "3".into()), ("Type", "2".into()), ("Invert", "false".into()), ("SampleType", "0".into()),
                    ("LumRange", range), ("LuminanceDepthSampleInfo", "0 0.500000 0.500000".into()),
                ],
            );
            li().holding([common(body(), "Mask/RangeMask", tr("Luminance range")).holding([m])])
        }
        Area::Brush(strokes) => {
            let all = strokes.iter().map(|s| write_stroke(c, r, s));
            let masks = Node::new(format!("{c}Masks")).holding([Node::new(format!("{r}Seq")).holding(all)]);
            li().holding([common(body(), "Mask/Aggregate", tr("Brush")).holding([masks])])
        }
    }
}

/// One brush stroke; it has the same shape in masks and in repaired places.
fn write_stroke(c: &str, r: &str, s: &Stroke) -> Node {
    let first = s.dabs.first().copied().unwrap_or([0.0, 0.0, 0.05, 0.0]);
    let mut n = Node::new(format!("{r}Description"));
    for (k, v) in [
        ("What", "Mask/Paint".into()), ("MaskActive", "true".into()), ("MaskBlendMode", "0".into()),
        ("MaskInverted", "false".into()), ("MaskSyncID", new_id()), ("MaskValue", real(s.value)),
        ("Radius", real(first[2])), ("Flow", real(s.flow)), ("CenterWeight", real(first[3])),
    ] {
        n.put(&format!("{c}{k}"), &v);
    }
    let mut lines = Vec::new();
    let (mut r0, mut h0) = (first[2], first[3]);
    for [x, y, rad, hard] in &s.dabs {
        if *rad != r0 {
            lines.push(format!("r {rad:.6}"));
            r0 = *rad;
        }
        if *hard != h0 {
            lines.push(format!("h {hard:.4}"));
            h0 = *hard;
        }
        lines.push(format!("d {x:.6} {y:.6}"));
    }
    let li = || Node::new(format!("{r}li"));
    let dabs = Node::new(format!("{r}Seq")).holding(lines.iter().map(|t| li().saying(t)));
    li().holding([n.holding([Node::new(format!("{c}Dabs")).holding([dabs])])])
}

// ---------------------------------------------------------------- what the app already knows

#[derive(Default)]
struct Store {
    known: HashMap<u64, Arc<Settings>>,
    /// A change still being written; it applies instead of the file.
    pending: HashMap<PathBuf, (u64, Arc<Settings>)>,
    facts: HashMap<u64, Facts>,
    /// Photos from the network that hold no settings, and their orientation.
    empty: HashSet<u64>,
    loaded: bool,
}

fn store() -> std::sync::MutexGuard<'static, Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    let mut s = S.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    if !std::mem::replace(&mut s.loaded, true)
        && let Some(t) = facts_file().and_then(|f| std::fs::read_to_string(f).ok())
    {
        for l in t.lines() {
            fact_line(l, &mut s);
        }
    }
    s
}

fn facts_file() -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(disk::cache_dir()?.join("sensors.txt")) }
}

/// Row: number of the photo and either "-" (no settings), or orientation, temperature and tint.
fn fact_line(l: &str, s: &mut Store) -> Option<()> {
    let mut p = l.split(' ');
    let id = u64::from_str_radix(p.next()?, 16).ok()?;
    let o = p.next()?;
    if o == "-" {
        s.empty.insert(id);
        return Some(());
    }
    let white = p.next().and_then(number).zip(p.next().and_then(number)).map(|(k, t)| [k, t]);
    s.facts.insert(id, Facts { orientation: o.parse().ok()?, white });
    Some(())
}

fn keep_line(text: &str) {
    use std::io::Write;
    let Some(f) = facts_file() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// Changes with every change of settings; tells a picture still made from the old ones.
static AGE: AtomicU64 = AtomicU64::new(1);

pub fn age() -> u64 {
    AGE.load(Ordering::SeqCst)
}

pub fn changed() -> u64 {
    AGE.fetch_add(1, Ordering::SeqCst) + 1
}

fn key(i: &Item) -> Option<u64> {
    match &i.side {
        Some(s) => Some(s.stamp),
        None => embed::holds(&i.ext).then_some(i.id),
    }
}

fn is_raw(i: &Item) -> bool {
    i.kind == Kind::Raw
}

/// Settings of the photo if already known; touches neither the disk nor the network.
pub fn known(i: &Item) -> Option<Arc<Settings>> {
    let s = store();
    if let Some(p) = s.pending.get(&i.path) {
        return Some(p.1.clone());
    }
    match key(i) {
        None => Some(Arc::default()),
        Some(k) if s.empty.contains(&k) => Some(Arc::default()),
        // A RAW from the same moment belongs to the photo: the JPG is straight from the camera and has no settings.
        Some(_) if i.twin.is_some() => Some(Arc::default()),
        Some(k) => s.known.get(&k).cloned(),
    }
}

/// Settings of the photo. A RAW without an .xmp file is not read at all, others at most once.
pub fn of(i: &Item) -> Arc<Settings> {
    if let Some(s) = known(i) {
        return s;
    }
    let Some(k) = key(i) else { return Arc::default() };
    let kept = disk::cache_dir().filter(|_| i.remote && !cfg!(test)).map(|d| d.join(format!("{k:016x}.xmpc")));
    let mut from_net = false;
    let doc = match kept.as_deref().and_then(|f| Doc::from_bytes(&std::fs::read(f).ok()?)) {
        Some(d) => Some(d),
        None => {
            from_net = true;
            match fetch(i) {
                Ok(d) => d,
                // A failed read is not remembered, it will be tried again next time.
                Err(()) => return Arc::default(),
            }
        }
    };
    let s = Arc::new(doc.as_ref().map(|d| for_file(i, read(d, is_raw(i)))).unwrap_or_default());
    if from_net {
        if doc.is_none() && i.side.is_none() {
            store().empty.insert(k);
            keep_line(&format!("{k:016x} -\n"));
        } else if let (Some(f), Some(d)) = (&kept, &doc) {
            disk::write_safely(f, |t| std::fs::write(t, d.text()).is_ok());
        }
    }
    store().known.insert(k, s.clone());
    s
}

/// For photos with settings inside, EXIF decides the orientation, the system has already used it when loading.
fn for_file(i: &Item, mut s: Settings) -> Settings {
    if i.side.is_none() && store().facts.get(&i.id).is_some_and(|f| f.orientation > 0) {
        s.look.shape.orientation = 0;
    }
    s
}

fn learn(i: &Item, f: Facts) {
    if store().facts.insert(i.id, f) != Some(f) {
        let w = f.white.map(|[k, t]| format!(" {k:.0} {t:.1}")).unwrap_or_default();
        keep_line(&format!("{:016x} {}{w}\n", i.id, f.orientation));
    }
}

fn fetch(i: &Item) -> Result<Option<Doc>, ()> {
    if let Some(s) = &i.side {
        let b = std::fs::read(&s.path).map_err(|_| ())?;
        let d = Doc::from_bytes(&b);
        return Ok(d.filter(|d| belongs(d, i)));
    }
    let r = Reader::open(&i.path, if i.remote { 128 << 10 } else { 32 << 10 }).ok_or(())?;
    let f = embed::find(&r).ok_or(())?;
    // The orientation came with the same read. Zero means the file does not state it.
    let turn = f.orientation.unwrap_or(0);
    if f.doc.is_some() || turn > 1 {
        let white = store().facts.get(&i.id).and_then(|f| f.white);
        learn(i, Facts { orientation: turn, white });
    }
    Ok(f.doc)
}

/// The .xmp file may belong to another photo with the same name and a different extension.
fn belongs(d: &Doc, i: &Item) -> bool {
    is_raw(i) || d.get(PHOTOSHOP, "SidecarForExtension").is_none_or(|e| e.eq_ignore_ascii_case(&i.ext))
}

/// Orientation in the file and for a RAW on request (`white`) also the light it was taken in.
pub fn facts(i: &Item, white: bool) -> Facts {
    let kept = store().facts.get(&i.id).copied();
    if let Some(f) = kept.filter(|f| !(white && is_raw(i)) || f.white.is_some()) {
        return Facts { orientation: f.orientation.max(1), ..f };
    }
    let mut out = Facts::default();
    if is_raw(i) {
        use crate::raw::Bytes;
        let Some(r) = Reader::open(&i.path, if white { 1 << 20 } else { 64 << 10 }) else { return out };
        out.orientation = crate::raw::header(&r).orientation.clamp(1, 8);
        if white {
            let head = r.take(0, (1 << 20).min(r.size())).unwrap_or_default();
            out.white = crate::mac::as_shot(&head, &i.ext).or(Some([5000.0, 5.0]));
        }
    } else if embed::holds(&i.ext) {
        let _ = of(i);
        if i.twin.is_some() && !store().facts.contains_key(&i.id) {
            let _ = fetch(i);
        }
        out.orientation = store().facts.get(&i.id).map_or(1, |f| f.orientation.max(1));
        return out;
    } else if let Some(s) = crate::mac::Source::from_path(&i.path) {
        out.orientation = s.info().orientation.clamp(1, 8);
    }
    learn(i, out);
    out
}

/// Applies the settings to a loaded picture. An unedited photo passes without delay.
pub fn dress(i: &Item, s: &Settings, d: Decoded) -> Decoded {
    let plain = Look::default();
    if s.look == plain {
        return d;
    }
    let white = is_raw(i) && s.look.white.is_some();
    let f = if d.turn > 0 && !white { Facts { orientation: d.turn, white: None } } else { facts(i, white) };
    let mut look = s.look.clone();
    if look.shape.orientation == f.orientation {
        look.shape.orientation = 0;
        if look == plain {
            return d;
        }
    }
    let full = look.shape.size(d.full.map(|n| n as usize), f.orientation).map(|n| n as u32);
    let mut px = d.px;
    let scale = px.size[0].max(px.size[1]) as f32 / d.full[0].max(d.full[1]).max(1) as f32;
    retouch::apply(&mut px, f.orientation, &look.spots, salt(i));
    if let Some(p) = detail::apply(&px, &look.fine, scale) {
        px = p;
    }
    if let Some(m) = look.camera.as_ref().filter(|_| !d.own) {
        film::repaint(&mut px, m);
    }
    Decoded { px: Base::new(px, f).render(&look), full, ..d }
}

/// Tells apart photos that have repaired places drawn at the same spot.
pub fn salt(i: &Item) -> u64 {
    hash(&[i.fold.rsplit_once('.').map_or(i.fold.as_str(), |x| x.0).as_bytes()])
}

/// While a change is being written, the new one is already shown. Returns the number of the change.
pub fn expect(i: &Item, c: &Change) -> u64 {
    let mut s = (*of(i)).clone();
    s.look = c.look.clone().unwrap_or(s.look);
    s.versions = c.versions.clone().unwrap_or(s.versions);
    s.words = c.words.clone().unwrap_or(s.words);
    s.caption = c.caption.clone().unwrap_or(s.caption);
    let age = changed();
    store().pending.insert(i.path.clone(), (age, Arc::new(s)));
    age
}

/// The change `age` is written (or it failed); a newer waiting one stays.
pub fn settle(path: &Path, age: u64) {
    let mut s = store();
    if s.pending.get(path).is_some_and(|p| p.0 <= age) {
        s.pending.remove(path);
    }
}

// ---------------------------------------------------------------- saving

#[derive(Default)]
pub struct Change {
    pub look: Option<Look>,
    pub stars: Option<u8>,
    pub label: Option<u8>,
    pub versions: Option<Arc<Vec<Version>>>,
    pub words: Option<Arc<Vec<String>>>,
    pub caption: Option<String>,
    /// Number of the settings change that should be written.
    pub age: u64,
}

/// Saves the change by the rules of Lightroom and returns the photo in its new state.
pub fn save(i: &Item, change: &Change) -> Result<Item, String> {
    let facts = if change.look.is_some() { facts(i, false) } else { Facts::default() };
    let edit = |d: &mut Doc, orientation: &mut Option<u16>| {
        let old = for_file(i, read(d, is_raw(i))).look;
        if let Some(l) = &change.look {
            write(d, &old, l, is_raw(i), &facts);
            *orientation = Some(l.shape.shown(facts.orientation)).filter(|o| *o != facts.orientation);
        }
        if let Some(s) = change.stars {
            d.set(XAP, "Rating", &s.to_string());
        }
        match change.label.map(rating::label_word) {
            Some(Some(word)) => d.set(XAP, "Label", word),
            Some(None) => d.remove(XAP, "Label"),
            None => {}
        }
        if let Some(v) = &change.versions {
            let text = |v: &Version| format!("{}\n{}", v.name, pack(&v.look, is_raw(i)).text());
            d.set_list(BLESK, "Versions", "Seq", &v.iter().map(text).collect::<Vec<_>>());
        }
        if let Some(w) = &change.words {
            d.set_list(DC, "subject", "Bag", w);
        }
        if let Some(c) = &change.caption {
            d.set_list(DC, "description", "Alt", &Some(c.clone()).filter(|c| !c.is_empty()).into_iter().collect::<Vec<_>>());
        }
        d.set(XAP, "MetadataDate", &stamp());
    };
    let was = change.look.as_ref().map(|_| of(i).look.clone());
    let new = if embed::holds(&i.ext) { save_inside(i, edit) } else { save_beside(i, edit) }?;
    if let (Some(was), Some(l)) = (was, &change.look) {
        crate::history::add(&i.path, &was, l, is_raw(i));
    }
    Ok(new)
}

impl Settings {
    /// How large a picture is needed so that at least `px` points remain after cropping.
    pub fn reach(&self, px: u32) -> u32 {
        let [l, t, r, b] = self.look.shape.crop;
        let kept = ((r - l) * (b - t)).max(0.0).sqrt().clamp(0.3, 1.0);
        (px as f32 / kept) as u32
    }
}

fn failed() -> &'static str {
    tr("The settings couldn't be saved. Can this folder be written to?")
}

/// Writes aside, puts it on disk and only then swaps; an interrupted write does not damage the old file.
fn replace(to: &Path, data: &[u8], like: Option<&Path>) -> Result<(), String> {
    use std::io::Write;
    let name = to.file_name().ok_or_else(failed)?.to_string_lossy().into_owned();
    let tmp = to.with_file_name(format!(".blesk-{}-{name}", std::process::id()));
    let run = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        if std::fs::metadata(&tmp)?.len() != data.len() as u64 {
            return Err(std::io::Error::other("incomplete write"));
        }
        if let Some(l) = like {
            copy_details(l, &tmp);
        }
        std::fs::rename(&tmp, to)
    };
    run().map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        failed().to_owned()
    })
}

/// Permissions, Finder tags and the creation date pass to the new file, the modification date will be today's.
fn copy_details(from: &Path, to: &Path) {
    use std::os::macos::fs::FileTimesExt;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    if let (Ok(a), Ok(b)) = (c(from), c(to)) {
        // SAFETY: both paths end with zero, the state is not used.
        unsafe { libc::copyfile(a.as_ptr(), b.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_METADATA) };
    }
    if let (Ok(m), Ok(f)) = (std::fs::metadata(from), std::fs::OpenOptions::new().write(true).open(to)) {
        let mut t = std::fs::FileTimes::new().set_modified(std::time::SystemTime::now());
        if let Ok(born) = m.created() {
            t = t.set_created(born);
        }
        let _ = f.set_times(t);
    }
}

fn save_beside(i: &Item, edit: impl Fn(&mut Doc, &mut Option<u16>)) -> Result<Item, String> {
    if !is_raw(i) && crate::decode::RAW.iter().any(|e| !embed::holds(e) && i.path.with_extension(e).exists()) {
        return Err(tr("There is a RAW with the same name next to this photo and the .xmp file would belong to it, so nothing was saved.").into());
    }
    let path = i.side.as_ref().map_or_else(|| i.path.with_extension("xmp"), |s| s.path.clone());
    let had = match std::fs::read(&path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(failed().into()),
    };
    let mut d = match &had {
        Some(b) => Doc::from_bytes(b).ok_or(tr("The settings file of this photo is damaged, it was left as it is."))?,
        None => Doc::blank(),
    };
    if !belongs(&d, i) {
        return Err(tr("The .xmp file with this name belongs to another photo, it was left as it is.").into());
    }
    edit(&mut d, &mut None);
    if d.get(PHOTOSHOP, "SidecarForExtension").is_none() {
        d.set(PHOTOSHOP, "SidecarForExtension", &i.ext.to_ascii_uppercase());
    }
    replace(&path, d.text().as_bytes(), had.is_some().then_some(path.as_path()))?;
    let m = std::fs::metadata(&path).map_err(|_| failed())?;
    let mut new = copy(i);
    new.side = Some(Side::new(path, scan::seconds(m.modified()), m.len()));
    remember(&new, &d);
    Ok(new)
}

fn save_inside(i: &Item, edit: impl Fn(&mut Doc, &mut Option<u16>)) -> Result<Item, String> {
    // A link stays a link, the file it points to changes.
    let path = std::fs::canonicalize(&i.path).map_err(|_| tr("The photo is no longer in its place."))?;
    let same = |m: &std::fs::Metadata| m.len() == i.size && scan::seconds(m.modified()) == i.modified;
    let changed = tr("Another program changed the photo in the meantime, please repeat the edit.");
    if !std::fs::metadata(&path).is_ok_and(|m| same(&m)) {
        return Err(changed.into());
    }
    let read_all = || {
        if i.remote { disk::whole(i.id, &i.path, &|| true) } else { std::fs::read(&path).ok().map(Arc::new) }
    };
    let old = read_all().ok_or(tr("The photo couldn't be read."))?;
    let f = embed::find(&old[..]).filter(|f| !f.broken).ok_or(tr("The settings inside this photo are damaged, it was left as it is."))?;
    let mut d = f.doc.unwrap_or_else(Doc::blank);
    let mut turn = None;
    edit(&mut d, &mut turn);
    let (data, _) = embed::put(&old, &d, turn).ok_or(tr("Settings can't be written to this file."))?;
    // Before the swap it is verified that the new file really is the same photo.
    let look = |b: &[u8]| crate::mac::Source::from_bytes(b, is_raw(i).then_some(i.ext.as_str())).map(|s| s.info());
    let (a, b) = (look(&old), look(&data));
    let plain = |x: &crate::mac::Info| crate::edit::plain_size(x.size.map(|n| n as usize), x.orientation);
    let fine = a.as_ref().map(plain) == b.as_ref().map(plain) && a.is_some_and(|x| x.size[0] > 0);
    // Very long settings are split into two parts in a JPG and need not be identical to the letter after joining.
    let text = d.text();
    let stored = embed::find(&data[..]).filter(|f| !f.broken).and_then(|f| f.doc);
    if !fine || stored.is_none_or(|s| text.len() < 60_000 && s.text() != text) {
        return Err(tr("The check before saving failed, the photo stayed unchanged.").into());
    }
    if !std::fs::metadata(&path).is_ok_and(|m| same(&m)) {
        return Err(changed.into());
    }
    replace(&path, &data, Some(&path))?;
    let m = std::fs::metadata(&path).map_err(|_| failed())?;
    let new = scan::make_item(i.path.clone(), m.len(), i.created, scan::seconds(m.modified()), i.added, i.remote)
        .ok_or_else(failed)?;
    let o = embed::find(&data[..]).and_then(|f| f.orientation).unwrap_or(0);
    let white = store().facts.get(&i.id).and_then(|f| f.white);
    learn(&new, Facts { orientation: if is_raw(i) { o.max(1) } else { o }, white });
    if i.remote {
        disk::keep(new.id, data);
    }
    if turn.is_none() && !cfg!(test) {
        crate::decode::carry(i.id, new.id);
    }
    remember(&new, &d);
    Ok(new)
}

fn remember(i: &Item, d: &Doc) {
    if let Some(k) = key(i) {
        let s = Arc::new(for_file(i, read(d, is_raw(i))));
        let mut st = store();
        st.empty.remove(&k);
        st.known.insert(k, s);
    }
}

fn copy(i: &Item) -> Item {
    Item {
        path: i.path.clone(),
        name: i.name.clone(),
        fold: i.fold.clone(),
        ext: i.ext.clone(),
        twin: i.twin.clone(),
        side: i.side.clone(),
        ..*i
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Shape;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("blesk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("samples").join(name)
    }

    fn only(d: &Path, name: &str) -> Item {
        let l = scan::list(d).unwrap();
        copy(l.items.iter().find(|i| i.name == name).unwrap())
    }

    fn busy_look(raw: bool) -> Look {
        let brush = Stroke { value: 1.0, flow: 0.8, dabs: vec![[0.2, 0.3, 0.05, 0.3], [0.25, 0.3, 0.05, 0.3], [0.3, 0.3, 0.08, 0.5]] };
        let erase = Stroke { value: 0.0, flow: 1.0, dabs: vec![[0.25, 0.3, 0.02, 0.0]] };
        let mut one = Local::new("Sky & \"more\"".into(), Area::Line { zero: [0.5, 0.6], full: [0.5, 0.2] });
        one.look = Sliders { exposure: -1.0, temperature: -0.2, hue: 18.0, toning: [210.0, 0.25], ..Sliders::default() };
        one.parts.push(Part { area: Area::Round { rect: [0.1, 0.2, 0.5, 0.6], angle: 12.5, feather: 0.4 }, inverted: false, value: 0.0 });
        one.parts.push(Part { area: Area::Light([0.1, 0.25, 0.75, 1.0]), inverted: true, value: 0.0 });
        let mut spot = Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[0.4, 0.5, 0.03, 0.5], [0.41, 0.52, 0.03, 0.5]] });
        spot.shift = [0.25, -0.125];
        let clone = Spot { kind: retouch::Kind::Clone, feather: 0.4, opacity: 0.8, ..spot.clone() };
        let mut red = Swatch::new([0.8, 0.25, 0.2]).unwrap();
        (red.shift, red.variance, red.range) = ([0.2, -0.5, 0.1], -0.3, 0.7);
        let extra = Extra {
            bands: [[0.1, 0.0, 0.0, 0.0, 0.0, -0.2, 0.0, 0.0], [0.0; 8], [0.0, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]],
            grade: [[210.0, 0.2, -0.1], [0.0, 0.0, 0.0], [40.0, 0.15, 0.0], [0.0; 3]],
            balance: 0.1,
            curves: [vec![[0.0, 0.0], [0.4, 0.6], [1.0, 1.0]], vec![], vec![], vec![[0.0, 0.2], [1.0, 1.0]]],
            ..Extra::default()
        };
        let mut two = Local::new("Brush".into(), Area::Brush(Arc::new(vec![brush, erase])));
        two.look.shadows = 0.5;
        (two.amount, two.on) = (0.75, false);
        Look {
            exposure: 0.45,
            contrast: 0.1,
            highlights: -0.6,
            shadows: 0.35,
            whites: 0.05,
            blacks: -0.12,
            texture: 0.2,
            clarity: -0.1,
            dehaze: 0.15,
            white: raw.then_some([5650.0, 12.0]),
            temperature: if raw { 0.0 } else { 0.25 },
            tint: if raw { 0.0 } else { -0.1 },
            vibrance: 0.3,
            saturation: -0.05,
            vignette: -0.4,
            locals: Arc::new(vec![one, two]),
            colors: Arc::new(vec![red]),
            spots: Arc::new(vec![spot, clone]),
            extra: Some(Arc::new(extra)),
            camera: raw.then(|| Arc::new(Match::parse(&"7f03".repeat(540)).unwrap())),
            film: Some(Film { name: "Fuji/Classic & <Neg>".into(), strength: 0.65 }),
            shape: Shape { crop: [0.1, 0.12, 0.8, 0.9], angle: -1.5, orientation: 6, persp_v: 0.1, ..Shape::default() },
            ..Look::default()
        }
    }

    /// Compares masks too; the order in the file is not known before writing.
    fn same(a: &Look, b: &Look) {
        assert_eq!(a.locals.len(), b.locals.len());
        for (x, y) in a.locals.iter().zip(b.locals.iter()) {
            assert_eq!(x, &Local { origin: x.origin, ..y.clone() });
        }
        assert_eq!(a.spots.len(), b.spots.len());
        let near = |x: &[f32], y: &[f32]| assert!(x.iter().zip(y).all(|(x, y)| (x - y).abs() < 1e-5), "{x:?} {y:?}");
        for (x, y) in a.spots.iter().zip(b.spots.iter()) {
            assert_eq!((x.kind, &x.strokes, x.feather, x.opacity), (y.kind, &y.strokes, y.feather, y.opacity));
            near(&x.shift, &y.shift);
        }
        assert_eq!(a.colors.len(), b.colors.len());
        for (x, y) in a.colors.iter().zip(b.colors.iter()) {
            near(&[x.at, x.shift, [x.range, x.variance, 0.0]].concat(), &[y.at, y.shift, [y.range, y.variance, 0.0]].concat());
            near(&[x.hue, x.sat, x.lum].concat(), &[y.hue, y.sat, y.lum].concat());
        }
        let rest = |l: &Look| Look { locals: Arc::default(), spots: Arc::default(), colors: Arc::default(), ..l.clone() };
        assert_eq!(rest(a), rest(b));
    }

    #[test]
    fn variants_and_moved_things_stay_in_the_file() {
        let mut s = Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[0.4, 0.5, 0.03, 1.0]] });
        s.variant = 7;
        let mut spots = vec![s];
        retouch::relocate(&mut spots, 0, [0.2, -0.1], false);
        spots.push(Spot { kind: retouch::Kind::Clone, ..spots[1].clone() });
        let mut d = Doc::blank();
        d.set(CRS, "Version", "15.0");
        write_spots(&mut d, &[], &spots);
        let back = self::spots(&d);
        assert_eq!(back.len(), 3);
        for (a, b) in spots.iter().zip(&back) {
            assert_eq!((a.kind, a.variant, a.moved, b.foreign), (b.kind, b.variant, b.moved, false));
            assert!(a.strokes == b.strokes && (a.shift[0] - b.shift[0]).abs() < 2e-6 && (a.shift[1] - b.shift[1]).abs() < 2e-6);
        }
    }

    #[test]
    fn remove_tool_and_point_colors_from_lightroom() {
        // Shape of a record from Lightroom; the values are made up.
        let ellipse = |x: f32| format!(r#"<crs:Masks><rdf:Seq><rdf:li crs:What="Mask/Ellipse" crs:MaskValue="1" crs:X="{x}" crs:Y="0.5" crs:SizeX="0.02" crs:SizeY="0.02"/></rdf:Seq></crs:Masks>"#);
        let area = |head: &str, x: f32| format!(r#"<rdf:li><rdf:Description {head}>{}</rdf:Description></rdf:li>"#, ellipse(x));
        let empty = vec!["-1.000000"; 19].join(", ");
        let t = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}"><rdf:Description rdf:about="" xmlns:crs="{CRS}" crs:ProcessVersion="15.4">
             <crs:RetouchAreas><rdf:Seq>{}{}{}</rdf:Seq></crs:RetouchAreas>
             <crs:PointColors><rdf:Seq><rdf:li>{empty}</rdf:li>
             <rdf:li>0.600000, 0.800000, 0.400000, 0.100000, -0.200000, 0.100000, 0.500000, 0.000000, 0.333333, 0.666667, 1.000000, 0.070000, 0.620000, 0.980000, 1.000000, 0.000000, 0.485205, 0.845205, 1.000000</rdf:li>
             </rdf:Seq></crs:PointColors></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            crate::xmp::RDF,
            area(r#"crs:SpotType="heal" crs:SourceState="sourceSetExplicitly" crs:SourceX="0.4" crs:OffsetY="0.6" crs:Opacity="1" crs:Feather="0.5""#, 0.3),
            area(r#"crs:SpotType="heal_patchmatch" crs:Opacity="1""#, 0.7),
            area(r#"crs:SpotType="something_new" crs:Opacity="1""#, 0.9),
        );
        let mut d = Doc::parse(&t).unwrap();
        let s = read(&d, true);
        use retouch::Kind;
        assert_eq!(s.look.spots.iter().map(|s| s.kind).collect::<Vec<_>>(), [Kind::Heal, Kind::Smart, Kind::Other]);
        assert!((s.look.spots[0].shift[0] - 0.1).abs() < 1e-5 && s.hidden == ["retouching"]);
        assert_eq!((s.look.colors.len(), s.look.colors[0].shift), (1, [0.1, -0.2, 0.1]));
        // A new spot is added, those from Lightroom stay identical to the letter.
        let mut new = s.look.clone();
        Arc::make_mut(&mut new.spots).push(Spot::new(Stroke { value: 1.0, flow: 1.0, dabs: vec![[0.2, 0.2, 0.02, 0.5]] }));
        write(&mut d, &s.look, &new, true, &Facts::default());
        let t = d.text();
        assert!(t.contains("heal_patchmatch") && t.contains("something_new") && t.contains("crs:SourceX=\"0.4\""));
        let again = read(&Doc::parse(&t).unwrap(), true).look;
        assert_eq!((again.spots.len(), again.spots[3].kind, again.spots[3].foreign), (4, Kind::Smart, false));
        // When someone moves the source in Lightroom, its repair counts.
        let x = d.text().replace("crs:SourceX=\"0.25", "crs:SourceX=\"0.35");
        if x != t {
            assert_eq!(read(&Doc::parse(&x).unwrap(), true).look.spots[3].kind, Kind::Heal);
        }
        write(&mut d, &again, &Look { spots: Arc::default(), colors: Arc::default(), ..again.clone() }, true, &Facts::default());
        assert!(!d.has(CRS, "RetouchAreas") && !d.has(CRS, "PointColors"));
    }

    #[test]
    fn what_is_written_reads_back() {
        for raw in [true, false] {
            let look = busy_look(raw);
            let mut d = Doc::blank();
            write(&mut d, &Look::default(), &look, raw, &Facts::default());
            let d = Doc::parse(&d.text()).unwrap();
            let got = read(&d, raw);
            same(&look, &got.look);
            assert!(got.hidden.is_empty());
            // A second change touches only what has changed.
            let mut next = got.look.clone();
            Arc::make_mut(&mut next.locals)[0].look.exposure = 0.5;
            next.contrast = 0.0;
            let mut e = d.clone();
            write(&mut e, &got.look, &next, raw, &Facts::default());
            same(&next, &read(&Doc::parse(&e.text()).unwrap(), raw).look);
            let ids = |d: &Doc| d.text().split("SyncID=\"").skip(1).map(|t| t[..32].to_owned()).collect::<Vec<_>>();
            assert_eq!(ids(&d), ids(&e));
            // A deleted mask disappears, the other one stays.
            let next = read(&e, raw).look;
            let mut less = next.clone();
            Arc::make_mut(&mut less.locals).remove(0);
            write(&mut e, &next, &less, raw, &Facts::default());
            same(&less, &read(&Doc::parse(&e.text()).unwrap(), raw).look);
        }
    }

    #[test]
    fn numbers_look_like_lightroom() {
        assert_eq!([whole(0.15), whole(-0.07), whole(0.0), whole(0.001)], ["+15", "-7", "0", "0"]);
        assert_eq!([real(0.033148), real(1.0), real(0.0), real(-0.0), real(-1.32572)], ["0.033148", "1", "0", "0", "-1.32572"]);
        let mut d = Doc::blank();
        write(&mut d, &Look::default(), &Look { exposure: 0.4, ..Look::default() }, true, &Facts::default());
        for (k, v) in [("Exposure2012", "+0.40"), ("WhiteBalance", "As Shot"), ("HasCrop", "False"), ("AlreadyApplied", "False")] {
            assert_eq!(d.get(CRS, k).as_deref(), Some(v), "{k}");
        }
        assert!(d.get(CRS, "Temperature").is_none());
    }

    #[test]
    fn foreign_things_survive() {
        // A mask from artificial intelligence and an Adobe look; the values are made up.
        let t = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{}"><rdf:Description rdf:about=""
             xmlns:crs="{CRS}" xmlns:xmp="{XAP}" xmp:Rating="4" crs:ProcessVersion="15.4" crs:Exposure2012="+1.00" crs:GrainAmount="20">
             <crs:Look><rdf:Description crs:Name="Adobe Color" crs:Contrast2012="+50"/></crs:Look>
             <crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li><rdf:Description crs:What="Correction" crs:CorrectionActive="true"
             crs:CorrectionName="Subject" crs:LocalExposure2012="0.25"><crs:CorrectionMasks><rdf:Seq>
             <rdf:li crs:What="Mask/Image" crs:MaskDigest="ABC" crs:MaskValue="1"/></rdf:Seq></crs:CorrectionMasks>
             </rdf:Description></rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            crate::xmp::RDF
        );
        let mut d = Doc::parse(&t).unwrap();
        let s = read(&d, true);
        assert_eq!((s.stars, s.look.exposure, s.look.contrast), (Some(4), 1.0, 0.0));
        assert!(s.look.locals[0].foreign && !s.look.locals[0].acts() && s.hidden.len() == 1);
        let mut new = s.look.clone();
        Arc::make_mut(&mut new.locals).push(Local::new("Jas".into(), Area::Light([0.0, 0.0, 0.3, 0.5])));
        write(&mut d, &s.look, &new, true, &Facts::default());
        let t = d.text();
        assert!(t.contains("Mask/Image") && t.contains("MaskDigest=\"ABC\"") && t.contains("Adobe Color") && t.contains("GrainAmount=\"20\""));
        let again = read(&Doc::parse(&t).unwrap(), true).look;
        assert_eq!((again.locals.len(), again.locals[1].origin), (2, Some(1)));
    }

    #[test]
    fn exported_photo_is_not_edited_twice() {
        let mut d = Doc::blank();
        for (k, v) in [("AlreadyApplied", "True"), ("Exposure2012", "+2.00"), ("Shadows2012", "+80"), ("ProcessVersion", "11.0")] {
            d.set(CRS, k, v);
        }
        d.set(XAP, "Rating", "2");
        let s = read(&d, false);
        assert_eq!((s.look.clone(), s.stars), (Look::default(), Some(2)));
        write(&mut d, &s.look, &Look { contrast: 0.2, ..Look::default() }, false, &Facts::default());
        assert_eq!(read(&d, false).look, Look { contrast: 0.2, shape: Shape { orientation: 1, ..Shape::default() }, ..Look::default() });
    }

    #[test]
    fn raw_gets_a_file_beside() {
        let d = dir("beside");
        std::fs::copy(sample("Landscape 02.raf"), d.join("Photo 1.RAF")).unwrap();
        let before = std::fs::read(d.join("Photo 1.RAF")).unwrap();
        let i = only(&d, "Photo 1.RAF");
        assert!(i.side.is_none() && *known(&i).unwrap() == Settings::default());
        let look = busy_look(true);
        let new = save(&i, &Change { look: Some(look.clone()), stars: Some(3), age: 1, ..Change::default() }).unwrap();
        same(&look, &of(&new).look);
        // Even after reading the folder again it is the same photo with the same settings.
        let seen = only(&d, "Photo 1.RAF");
        assert_eq!((seen.id, &seen.side), (i.id, &new.side));
        assert!(seen.side.as_ref().unwrap().path.ends_with("Photo 1.xmp"));
        let t = std::fs::read_to_string(d.join("Photo 1.xmp")).unwrap();
        assert!(t.contains("photoshop:SidecarForExtension=\"RAF\"") && t.contains("xmp:Rating=\"3\""));
        assert_eq!(std::fs::read(d.join("Photo 1.RAF")).unwrap(), before);
        let new = save(&new, &Change { stars: Some(5), label: Some(2), ..Change::default() }).unwrap();
        assert_eq!(of(&new).label, Some(2));
        assert!(std::fs::read_to_string(&new.side.as_ref().unwrap().path).unwrap().contains("Label=\"Yellow\""));
        let new = save(&new, &Change { label: Some(0), ..Change::default() }).unwrap();
        assert_eq!(of(&new).label, Some(0));
        same(&look, &of(&new).look);
        assert_eq!(of(&new).stars, Some(5));
        // A damaged file is not overwritten.
        std::fs::write(d.join("Photo 1.xmp"), "damaged").unwrap();
        assert!(save(&only(&d, "Photo 1.RAF"), &Change { stars: Some(1), ..Change::default() }).is_err());
        assert_eq!(std::fs::read(d.join("Photo 1.xmp")).unwrap(), "damaged".as_bytes());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2, "a temporary file was left behind");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn jpeg_holds_its_settings() {
        let d = dir("inside");
        std::fs::copy(sample("Landscape 04.jpg"), d.join("a.jpg")).unwrap();
        let i = only(&d, "a.jpg");
        assert_eq!(*of(&i), Settings::default());
        let picture = |p: &Path| crate::decode::system(&only(p, "a.jpg"), 300, None, &|| true).unwrap();
        let old = picture(&d);
        let look = busy_look(false);
        let new = save(&i, &Change { look: Some(look.clone()), stars: Some(4), age: 1, ..Change::default() }).unwrap();
        assert!(new.id != i.id && !d.join("a.xmp").exists());
        assert_eq!(only(&d, "a.jpg").id, new.id);
        // The orientation is in EXIF or in XMP; the result on screen must be turned exactly once.
        let raw = picture(&d);
        let shown = dress(&new, &of(&new), raw);
        let mut healed = old.px.clone();
        retouch::apply(&mut healed, old.turn, &look.spots, salt(&i));
        let want = Base::new(healed, Facts { orientation: old.turn, white: None }).render(&look);
        assert_eq!(shown.px.size, want.size);
        let far = shown.px.px.iter().zip(&want.px).filter(|(a, b)| a.r().abs_diff(b.r()) > 3).count();
        assert!(far * 100 < want.px.len(), "{far} of {}", want.px.len());
        // A photo someone changed in the meantime is not overwritten.
        assert!(save(&i, &Change { stars: Some(1), ..Change::default() }).is_err());
        let back = save(&new, &Change { look: Some(Look::default()), stars: None, age: 2, ..Change::default() }).unwrap();
        let plain = dress(&back, &of(&back), picture(&d));
        assert!(plain.px.size == old.px.size && plain.px.px == old.px.px);
        assert_eq!(of(&back).stars, Some(4));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "a temporary file was left behind");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn png_turns_only_once() {
        let d = dir("png");
        let img = image::RgbImage::from_fn(60, 40, |x, y| image::Rgb([x as u8 * 4, y as u8 * 6, 90]));
        img.save(d.join("a.png")).unwrap();
        let i = only(&d, "a.png");
        let look = Look { shape: Shape { orientation: 6, ..Shape::default() }, ..Look::default() };
        let new = save(&i, &Change { look: Some(look), stars: None, age: 1, ..Change::default() }).unwrap();
        let raw = crate::decode::system(&new, 300, None, &|| true).unwrap();
        assert_eq!(dress(&new, &of(&new), raw).px.size, [40, 60]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn heic_beside_raw_is_left_alone() {
        let d = dir("heic");
        for n in ["a.heic", "a.raf", "b.heic"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let stars = Change { stars: Some(2), ..Change::default() };
        assert!(save(&only(&d, "a.heic"), &stars).is_err() && !d.join("a.xmp").exists());
        assert!(save(&only(&d, "b.heic"), &stars).is_ok() && d.join("b.xmp").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Real files from Lightroom: `XMP=folder cargo test real_files -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_files() {
        for e in std::fs::read_dir(std::env::var_os("XMP").unwrap()).unwrap().flatten() {
            if e.path().extension().is_none_or(|x| x != "xmp") {
                continue;
            }
            let Some(d) = Doc::from_bytes(&std::fs::read(e.path()).unwrap()) else {
                println!("{:?}: CANNOT BE READ", e.file_name());
                continue;
            };
            let s = read(&d, true);
            let foreign = s.look.locals.iter().filter(|l| l.foreign).count();
            println!("{:?}: masks {} (foreign {foreign}), hidden {:?}", e.file_name(), s.look.locals.len(), s.hidden);
            for l in s.look.locals.iter() {
                let parts: Vec<_> = l.parts.iter().map(|p| format!("{:?}", p.area).chars().take(60).collect::<String>()).collect();
                println!("   {} {parts:?} {:?}", l.name, l.look);
            }
            let mut w = d.clone();
            let mut new = s.look.clone();
            new.exposure += 0.1;
            write(&mut w, &s.look, &new, true, &Facts::default());
            let again = read(&Doc::parse(&w.text()).unwrap(), true);
            assert_eq!(again.look.locals, s.look.locals);
            assert_eq!(again.look.extra, s.look.extra);
        }
    }

    #[test]
    fn words_and_versions_go_with_the_photo() {
        let d = dir("words");
        for (from, name) in [(None, "a.arw"), (Some("samples/Landscape 04.jpg"), "b.jpg")] {
            match from {
                Some(f) => drop(std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join(f), d.join(name)).unwrap()),
                None => std::fs::write(d.join(name), b"raw").unwrap(),
            }
            let i = only(&d, name);
            let words = Arc::new(vec!["Tatry & more".to_owned(), "leto".to_owned()]);
            let mut look = Look { exposure: 0.5, ..Look::default() };
            look.tweak(|x| x.gray = true);
            let versions = Arc::new(vec![Version { name: "Čierno-biela <1>".into(), look: look.clone() }]);
            let change = Change { words: Some(words.clone()), caption: Some("Ráno \"doma\"".into()), versions: Some(versions.clone()), ..Change::default() };
            save(&i, &change).unwrap();
            // Everything is read again from the disk.
            let doc = fetch(&only(&d, name)).unwrap().unwrap();
            let s = read(&doc, is_raw(&i));
            assert_eq!((&s.words, s.caption.as_str(), &s.versions), (&words, "Ráno \"doma\"", &versions), "{name}");
            assert_eq!(s.look, Look::default());
            save(&only(&d, name), &Change { words: Some(Arc::default()), caption: Some(String::new()), versions: Some(Arc::default()), ..Change::default() }).unwrap();
            let s = read(&fetch(&only(&d, name)).unwrap().unwrap(), is_raw(&i));
            assert!(s.words.is_empty() && s.caption.is_empty() && s.versions.is_empty());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sharpness_and_noise() {
        for raw in [false, true] {
            let look = Look {
                fine: Fine { sharp: 0.4, radius: 1.6, edges: 0.3, noise: 0.25, color: 0.2, grain: 0.5, size: 0.6 },
                ..Look::default()
            };
            let mut d = Doc::blank();
            write(&mut d, &Look::default(), &look, raw, &Facts::default());
            let f = read(&d, raw).look.fine;
            for (a, b) in [(f.sharp, 0.4), (f.edges, 0.3), (f.noise, 0.25), (f.color, 0.2), (f.grain, 0.5), (f.size, 0.6)] {
                assert!((a - b).abs() < 0.01, "{raw} {f:?}");
            }
            assert_eq!(f.radius, 1.6);
        }
        // What Lightroom gives every RAW is not an edit.
        let mut d = Doc::blank();
        write(&mut d, &Look::default(), &Look { exposure: 1.0, ..Look::default() }, true, &Facts::default());
        assert!(d.has(CRS, "Sharpness") && read(&d, true).look.fine == Fine::default());
    }
}
