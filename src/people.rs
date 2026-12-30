//! Photos of the same person. Faces are found and grouped by macOS 27 in a small helper program, only when
//! somebody opens this panel. What was found stays on this Mac and can be forgotten at any time.

use crate::app::App;
use crate::content::picture;
use crate::decode::Kind;
use crate::kit::{self, ACCENT, BG, HOVER, PICKED, RAISED, TEXT, WEAK};
use crate::lang::{self, tr, trf};
use crate::scan::{Item, fold};
use crate::{disk, mac};
use eframe::egui::{self, Align2, Color32, Frame, Margin, Panel, Rect, ScrollArea, Sense, Stroke, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// How many photos the helper gets at once.
const PART: usize = 40;

/// The helper next to the app; `None` on older systems and in builds without it.
pub fn helper() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            if mac::system_version() < 27 {
                return None;
            }
            let me = std::env::current_exe().ok()?;
            let dir = me.parent()?;
            [dir.join("../Helpers/blesk-helper"), dir.join("blesk-helper")].into_iter().find(|p| p.is_file())
        })
        .as_deref()
}

/// A face in a photo; the area is in fractions of the picture, from the left and from the bottom.
#[derive(Clone, Debug, PartialEq)]
struct Face {
    id: String,
    photo: u64,
    area: [f32; 4],
}

type Group = (String, Vec<Face>);

struct Person {
    /// The name, or the mark of the group for one without a name.
    key: String,
    name: String,
    photos: HashSet<u64>,
    /// The largest face from the open folder.
    face: Face,
    hidden: bool,
}

enum News {
    Left(usize),
    Found(Vec<Group>),
    Failed,
}

struct Job {
    inbox: Receiver<News>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        end(&self.child);
    }
}

fn end(child: &Mutex<Option<Child>>) {
    if let Some(mut c) = child.lock().ok().and_then(|mut c| c.take()) {
        let _ = c.kill();
        let _ = c.wait();
    }
}

type Drawn = (String, Option<mac::Pixels>);

pub struct View {
    job: Option<Job>,
    failed: bool,
    asked: bool,
    left: usize,
    groups: Vec<Group>,
    people: Vec<Person>,
    chosen: Option<String>,
    /// Others chosen together with it.
    also: Vec<String>,
    /// Faces of strangers nobody wants to see here.
    hidden: HashSet<String>,
    /// Show the hidden ones too.
    all: bool,
    typed: String,
    /// The list of known names under the field is open; `at` is the row chosen by arrows.
    listed: bool,
    at: Option<usize>,
    /// The field gets the keyboard as soon as it is drawn.
    write: bool,
    /// Names before the last change and who was chosen then.
    before: Option<(Names, String, Vec<String>)>,
    /// For the check screenshot: chooses the first one without a name.
    pub demo: bool,
    names: Names,
    pics: HashMap<String, Option<egui::TextureHandle>>,
    drawn: (Sender<Drawn>, Receiver<Drawn>),
    drawing: usize,
}

fn folder() -> Option<PathBuf> {
    Some(disk::support_dir()?.join("People"))
}

type Names = Vec<(String, Vec<String>)>;

/// Known names for what is being typed: those with most photos first, and those where a word begins with it before the rest.
/// `own` is the present name of the person.
fn offer(names: &[(String, Vec<String>)], typed: &str, own: &str) -> Vec<String> {
    let asked = fold(typed.trim());
    // Nothing has been typed yet.
    let all = asked.is_empty() || typed.trim() == own;
    let mut out: Vec<_> = names
        .iter()
        .filter(|n| n.0 != own)
        .filter_map(|(n, faces)| {
            let f = fold(n);
            let begins = f.starts_with(&asked) || f.split_whitespace().any(|w| w.starts_with(&asked));
            (all || f.contains(&asked)).then_some((!all && !begins, std::cmp::Reverse(faces.len()), n))
        })
        .collect();
    out.sort();
    out.into_iter().map(|o| o.2.clone()).collect()
}

/// Names with the faces they were given to: the marks of groups may change when photos are added.
fn load_names(dir: &Path) -> Vec<(String, Vec<String>)> {
    let text = std::fs::read_to_string(dir.join("names.txt")).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(n, f)| (n.to_owned(), f.split(' ').map(str::to_owned).collect())).collect()
}

fn save_names(dir: &Path, names: &[(String, Vec<String>)]) -> bool {
    let text: String = names.iter().map(|(n, f)| format!("{n}\t{}\n", f.join(" "))).collect();
    save(dir, "names.txt", &text)
}

fn save(dir: &Path, file: &str, text: &str) -> bool {
    let mut ok = std::fs::create_dir_all(dir).is_ok();
    disk::write_safely(&dir.join(file), |p| {
        ok &= std::fs::write(p, text).is_ok();
        ok
    });
    ok
}

fn load_hidden(dir: &Path) -> HashSet<String> {
    std::fs::read_to_string(dir.join("hidden.txt")).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// Names of people in every photo, without looking for faces again. The mark of a face holds the photo it is in.
pub fn who() -> HashMap<u64, Vec<String>> {
    let mut all: HashMap<u64, Vec<String>> = HashMap::new();
    for (name, faces) in folder().map(|d| load_names(&d)).unwrap_or_default() {
        for photo in faces.iter().filter_map(|f| u64::from_str_radix(f.split('_').find(|p| p.len() == 16)?, 16).ok()) {
            let names = all.entry(photo).or_default();
            if !names.contains(&name) {
                names.push(name.clone());
            }
        }
    }
    all
}

/// The name most of the named faces in the group have.
fn name_of(faces: &[Face], names: &HashMap<&str, &str>) -> Option<String> {
    let mut votes: HashMap<&str, usize> = HashMap::new();
    for f in faces {
        if let Some(n) = names.get(f.id.as_str()) {
            *votes.entry(n).or_default() += 1;
        }
    }
    votes.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0))).map(|v| v.0.to_owned())
}

/// People in the open folder. `shown` leads from every photo to the one that stands for it in the list.
fn gather(groups: &[Group], names: &[(String, Vec<String>)], hidden: &HashSet<String>, shown: &HashMap<u64, u64>) -> Vec<Person> {
    let by_face: HashMap<&str, &str> = names.iter().flat_map(|(n, f)| f.iter().map(move |f| (f.as_str(), n.as_str()))).collect();
    let mut all: HashMap<String, Person> = HashMap::new();
    for (mark, faces) in groups {
        let name = name_of(faces, &by_face);
        // Groups with the same name are one person: the system sometimes splits one in two.
        let key = name.clone().unwrap_or_else(|| format!("\t{mark}"));
        for f in faces {
            let Some(photo) = shown.get(&f.photo) else { continue };
            let p = all.entry(key.clone()).or_insert_with(|| Person {
                key: key.clone(),
                name: name.clone().unwrap_or_default(),
                photos: HashSet::new(),
                face: f.clone(),
                hidden: name.is_none() && faces.iter().any(|f| hidden.contains(&f.id)),
            });
            p.photos.insert(*photo);
            if f.area[2] * f.area[3] > p.face.area[2] * p.face.area[3] {
                p.face = f.clone();
            }
        }
    }
    // A stranger from one photo would only be in the way.
    let mut out: Vec<_> = all.into_values().filter(|p| p.photos.len() > 1 || !p.name.is_empty()).collect();
    out.sort_by(|a, b| b.photos.len().cmp(&a.photos.len()).then_with(|| a.key.cmp(&b.key)));
    out
}

fn face_line(l: &str) -> Option<(&str, Face)> {
    let mut p = l.split('\t');
    let (group, id) = (p.next()?, p.next()?.to_owned());
    let photo = u64::from_str_radix(p.next()?, 16).ok()?;
    let area: Vec<f32> = p.next()?.split(' ').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    Some((group, Face { id, photo, area: area.try_into().ok()? }))
}

/// Everything the helper does for one folder; `None` when it ended or did not answer as expected.
fn work(helper: &Path, dir: &Path, items: &[Arc<Item>], child: &Mutex<Option<Child>>, stop: &AtomicBool, tell: &dyn Fn(News)) -> Option<()> {
    std::fs::create_dir_all(dir.join("faces")).ok()?;
    let mut run = Command::new(helper).arg("people").arg(dir.join("faces")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let (ask, answers) = (run.stdin.take(), run.stdout.take());
    *child.lock().ok()? = Some(run);
    if stop.load(Ordering::Relaxed) {
        end(child);
        return None;
    }
    let mut ask = ask?;
    let mut answers = BufReader::new(answers?).lines().map_while(Result::ok);
    // Reads up to the line with the given letter.
    let mut until = |last: &str, each: &mut dyn FnMut(&str)| -> Option<()> {
        for l in answers.by_ref() {
            let Some(l) = l.strip_prefix('#') else { continue };
            if l == last {
                return Some(());
            }
            if l == "X" {
                return None;
            }
            each(l);
        }
        None
    };
    until("R", &mut |_| {})?;
    let list = dir.join("seen.txt");
    let seen: HashSet<u64> =
        std::fs::read_to_string(&list).unwrap_or_default().lines().filter_map(|l| u64::from_str_radix(l, 16).ok()).collect();
    let missing: Vec<_> = items.iter().filter(|i| !seen.contains(&i.id)).collect();
    // Only smaller copies are given out: it is several times faster, and RAW files need no developing.
    let copies = copies();
    std::fs::create_dir_all(&copies).ok()?;
    let clean = Cleaner(copies.clone());
    let groups = |ask: &mut dyn Write, until: &mut dyn FnMut(&str, &mut dyn FnMut(&str)) -> Option<()>| -> Option<()> {
        writeln!(ask, "G").ok()?;
        let mut all: HashMap<String, Vec<Face>> = HashMap::new();
        until("E", &mut |l| {
            if let Some((g, f)) = l.strip_prefix("F\t").and_then(face_line) {
                all.entry(g.to_owned()).or_default().push(f);
            }
        })?;
        tell(News::Found(all.into_iter().collect()));
        Some(())
    };
    tell(News::Left(missing.len()));
    groups(&mut ask, &mut until)?;
    for (n, part) in missing.chunks(PART).enumerate() {
        let made = kit::spread(part, |i| {
            mac::give_way();
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let to = copies.join(format!("{:016x}.jpg", i.id));
            let way = mac::Way { kind: "public.jpeg", quality: 0.85, srgb: false, data: false, place: false };
            picture(i).filter(|p| mac::save_as(p, &i.path, &to, &way)).map(|_| (i.id, to))
        });
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        for (id, to) in made.iter().flatten() {
            writeln!(ask, "A\t{id:016x}\t{}", to.display()).ok()?;
        }
        writeln!(ask).ok()?;
        until("D", &mut |_| {})?;
        for (_, to) in made.iter().flatten() {
            let _ = std::fs::remove_file(to);
        }
        // Also the unreadable ones, so that they are not tried again and again.
        let done: String = part.iter().filter(|i| disk::at_hand(&i.path)).map(|i| format!("{:016x}\n", i.id)).collect();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&list) {
            let _ = f.write_all(done.as_bytes());
        }
        tell(News::Left(missing.len().saturating_sub((n + 1) * PART)));
        // The first people are shown soon, then less and less often.
        if (n + 1).is_power_of_two() || (n + 1) * PART >= missing.len() {
            groups(&mut ask, &mut until)?;
        }
    }
    drop(clean);
    Some(())
}

fn copies() -> PathBuf {
    std::env::temp_dir().join(format!("blesk-people-{}", std::process::id()))
}

/// The app is closing: the threads end with it, so what they would clean is cleaned here.
pub fn clean_up() {
    let _ = std::fs::remove_dir_all(copies());
}

/// Deletes the copies however the work ends.
struct Cleaner(PathBuf);

impl Drop for Cleaner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The face with a bit of room around, as a small square.
fn portrait(px: &mac::Pixels, [x, y, w, h]: [f32; 4]) -> Option<mac::Pixels> {
    let [pw, ph] = px.size.map(|n| n as f32);
    let side = ((w * pw).max(h * ph) * 1.5).min(pw).min(ph).round() as usize;
    if side < 8 {
        return None;
    }
    let from = |mid: f32, all: usize| ((mid - side as f32 / 2.0).max(0.0) as usize).min(all - side);
    let (left, top) = (from((x + w / 2.0) * pw, px.size[0]), from((1.0 - y - h / 2.0) * ph, px.size[1]));
    let rows = px.px.chunks_exact(px.size[0]).skip(top).take(side);
    let cut = mac::Pixels { size: [side, side], px: rows.flat_map(|r| &r[left..left + side]).copied().collect() };
    Some(cut.shrunk(160))
}

impl View {
    fn new() -> Self {
        Self {
            job: None,
            failed: false,
            asked: false,
            left: 0,
            groups: Vec::new(),
            people: Vec::new(),
            chosen: None,
            also: Vec::new(),
            hidden: folder().map(|d| load_hidden(&d)).unwrap_or_default(),
            all: false,
            typed: String::new(),
            listed: false,
            at: None,
            write: false,
            before: None,
            demo: false,
            names: folder().map(|d| load_names(&d)).unwrap_or_default(),
            pics: HashMap::new(),
            drawn: channel(),
            drawing: 0,
        }
    }

    /// Another folder or other files in it.
    pub fn again(&mut self) {
        (self.job, self.asked, self.failed, self.left) = (None, false, false, 0);
    }

    /// The file of the photo has changed, the faces in it have not.
    pub fn carry(&mut self, old: u64, new: u64) {
        self.groups.iter_mut().flat_map(|g| &mut g.1).filter(|f| f.photo == old).for_each(|f| f.photo = new);
        for p in &mut self.people {
            if p.photos.remove(&old) {
                p.photos.insert(new);
            }
            if p.face.photo == old {
                p.face.photo = new;
            }
        }
    }

    pub fn holds(&self, i: &Item) -> bool {
        let Some(c) = &self.chosen else { return true };
        let mut some = self.people.iter().filter(|p| p.key == *c || self.also.contains(&p.key)).peekable();
        some.peek().is_none() || some.any(|p| p.photos.contains(&i.id))
    }

    /// Gives the person a name; an empty one takes it away.
    fn rename(&mut self, key: &str, name: &str) -> bool {
        let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        // The same name written with other capitals is the same person.
        if let Some(n) = self.names.iter().find(|n| n.0 != key && n.0.to_lowercase() == name.to_lowercase()) {
            name.clone_from(&n.0);
        }
        let before = self.names.clone();
        let by_face: HashMap<&str, &str> = self.names.iter().flat_map(|(n, f)| f.iter().map(move |f| (f.as_str(), n.as_str()))).collect();
        let mine = |g: &Group| {
            let k = name_of(&g.1, &by_face).unwrap_or_else(|| format!("\t{}", g.0));
            k == key || self.also.contains(&k)
        };
        let faces: HashSet<String> = self.groups.iter().filter(|g| mine(g)).flat_map(|g| g.1.iter().map(|f| f.id.clone()))
            // A name belongs to its faces from other folders too.
            .chain(self.names.iter().filter(|n| n.0 == key || self.also.contains(&n.0)).flat_map(|n| n.1.iter().cloned()))
            .collect();
        for (_, f) in &mut self.names {
            f.retain(|f| !faces.contains(f));
        }
        if !name.is_empty() {
            match self.names.iter_mut().find(|n| n.0 == name) {
                Some(n) => n.1.extend(faces),
                None => self.names.push((name.clone(), faces.into_iter().collect())),
            }
        }
        self.names.retain(|n| !n.1.is_empty());
        self.before = Some((before, key.to_owned(), std::mem::take(&mut self.also)));
        self.typed.clone_from(&name);
        self.chosen = (!name.is_empty()).then_some(name);
        folder().is_some_and(|d| save_names(&d, &self.names))
    }

    /// Takes the last change of a name back, people joined by mistake come apart again.
    fn take_back(&mut self) -> bool {
        let Some((names, key, also)) = self.before.take() else { return true };
        (self.names, self.also) = (names, also);
        self.typed = if key.starts_with('\t') { String::new() } else { key.clone() };
        self.chosen = Some(key);
        folder().is_some_and(|d| save_names(&d, &self.names))
    }

    fn choose(&mut self, person: Option<(String, String)>) {
        let (key, name) = person.unzip();
        // One without a name is chosen mostly to get it.
        self.write = name.as_ref().is_some_and(String::is_empty);
        (self.chosen, self.typed) = (key, name.unwrap_or_default());
        (self.listed, self.at, self.before) = (false, None, None);
        self.also.clear();
    }

    /// Adds a person to the chosen ones or takes them out.
    fn choose_also(&mut self, key: String, name: String) {
        match &self.chosen {
            None => return self.choose(Some((key, name))),
            Some(c) if *c == key => {
                // The next one takes its place.
                let next = self.also.pop();
                let left = std::mem::take(&mut self.also);
                let name = next.as_ref().and_then(|n| self.people.iter().find(|p| p.key == *n)).map(|p| p.name.clone());
                self.choose(next.zip(name));
                self.also = left;
                return;
            }
            Some(_) => {}
        }
        match self.also.iter().position(|k| *k == key) {
            Some(n) => drop(self.also.remove(n)),
            None => {
                self.also.push(key);
                // They are probably all the one who already has a name.
                if self.typed.trim().is_empty() {
                    self.typed = name;
                }
            }
        }
        (self.write, self.at, self.before) = (true, None, None);
    }

    /// Another look at the faces gives groups other marks and sometimes other faces. The chosen ones stay chosen,
    /// so that a name being written is not lost.
    fn regroup(&mut self, new: Vec<Group>) {
        let old = std::mem::replace(&mut self.groups, new);
        for key in self.chosen.iter_mut().chain(&mut self.also) {
            let Some(was) = key.strip_prefix('\t').and_then(|k| old.iter().find(|g| g.0 == k)) else { continue };
            let ids: HashSet<&str> = was.1.iter().map(|f| f.id.as_str()).collect();
            let shared = |g: &Group| g.1.iter().filter(|f| ids.contains(f.id.as_str())).count();
            if let Some(g) = self.groups.iter().max_by_key(|g| shared(g)).filter(|g| shared(g) > 0) {
                *key = format!("\t{}", g.0);
            }
        }
        let chosen = self.chosen.clone();
        let mut seen = HashSet::new();
        self.also.retain(|k| Some(k) != chosen.as_ref() && seen.insert(k.clone()));
    }

    /// New photos of a person with a name: their faces get it too, so the person is found by name everywhere and
    /// stays together when the system groups faces differently.
    fn learn(&mut self) -> bool {
        let by_face: HashMap<&str, &str> = self.names.iter().flat_map(|(n, f)| f.iter().map(move |f| (f.as_str(), n.as_str()))).collect();
        let mut new: HashMap<String, Vec<String>> = HashMap::new();
        for (_, faces) in &self.groups {
            if let Some(n) = name_of(faces, &by_face) {
                new.entry(n).or_default().extend(faces.iter().filter(|f| !by_face.contains_key(f.id.as_str())).map(|f| f.id.clone()));
            }
        }
        new.retain(|_, f| !f.is_empty());
        let any = !new.is_empty();
        for (n, faces) in &mut self.names {
            faces.extend(new.remove(n).unwrap_or_default());
        }
        any
    }

    /// Hides a stranger or shows them again.
    fn hide(&mut self, key: &str, hide: bool) -> bool {
        for (_, faces) in self.groups.iter().filter(|g| key.strip_prefix('\t') == Some(&g.0)) {
            for f in faces {
                if hide { self.hidden.insert(f.id.clone()) } else { self.hidden.remove(&f.id) };
            }
        }
        if hide && self.chosen.as_deref() == Some(key) {
            self.choose(None);
        }
        self.also.retain(|k| k != key);
        let mut all: Vec<_> = self.hidden.iter().map(String::as_str).collect();
        all.sort_unstable();
        folder().is_some_and(|d| save(&d, "hidden.txt", &all.join("\n")))
    }

    /// The field with a name and the list of known names under it. Returns the name to be given.
    fn name_field(&mut self, ui: &mut egui::Ui, own: &str) -> Option<String> {
        use egui::{Key, Modifiers};
        let id = ui.scope_id().with("name");
        let names = if self.listed { offer(&self.names, &self.typed, own) } else { Vec::new() };
        let last = names.len().saturating_sub(1);
        let mut moved = false;
        if !names.is_empty() && ui.memory(|m| m.has_focus(id)) {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                (self.at, moved) = (Some(self.at.map_or(0, |a| (a + 1).min(last))), true);
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                (self.at, moved) = (self.at.and_then(|a| a.checked_sub(1)), true);
            }
        }
        let e = ui.add(egui::TextEdit::singleline(&mut self.typed).id(id).hint_text(tr("Name of the person")).desired_width(200.0));
        if std::mem::take(&mut self.write) {
            e.request_focus();
            self.listed = true;
        }
        if e.gained_focus() || e.clicked() || e.changed() {
            (self.listed, self.at) = (true, None);
        }
        if e.lost_focus() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                self.listed = false;
                return Some(self.at.take().and_then(|a| names.get(a).cloned()).unwrap_or_else(|| self.typed.clone()));
            }
            if ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::Tab)) {
                self.listed = false;
            }
        }
        if !self.listed || names.is_empty() {
            return None;
        }
        let mut picked = None;
        let list = egui::Area::new(id.with("list")).order(egui::Order::Foreground).fixed_pos(e.rect.left_bottom() + vec2(0.0, 4.0)).show(ui.ctx(), |ui| {
            Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(e.rect.width().max(200.0));
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for (n, name) in names.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                        let on = self.at == Some(n);
                        if on && moved {
                            resp.scroll_to_me(None);
                        }
                        if !ui.is_rect_visible(r) {
                            continue;
                        }
                        if on || resp.hovered() {
                            ui.painter().rect_filled(r, 4.0, if on { PICKED } else { HOVER });
                        }
                        let round = Rect::from_center_size(pos2(r.left() + 19.0, r.center().y), vec2(28.0, 28.0));
                        // The face is known only of those who are in the open folder.
                        let face = self.people.iter().find(|p| p.name == *name).and_then(|p| self.pics.get(&p.face.id)?.as_ref());
                        match face {
                            Some(t) => egui::Image::new((t.id(), round.size())).corner_radius(14).paint_at(ui, round),
                            None => {
                                ui.painter().circle_filled(round.center(), 14.0, RAISED);
                                let first = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                                ui.painter().text(round.center(), Align2::CENTER_CENTER, first, kit::font(13.0), WEAK);
                            }
                        }
                        kit::text_in(ui.painter(), r.with_min_x(r.left() + 42.0).with_max_x(r.right() - 6.0), Align2::LEFT_CENTER, name, 13.0, TEXT);
                        if resp.clicked() {
                            picked = Some(name.clone());
                        }
                    }
                });
            });
        });
        let outside = |p: egui::Pos2| !list.response.rect.contains(p) && !e.rect.contains(p);
        if picked.is_some() || ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(outside)) {
            self.listed = false;
        }
        picked
    }
}

impl App {
    pub fn toggle_people(&mut self) {
        self.people = match self.people.take() {
            Some(_) => None,
            None => Some(View::new()),
        };
        self.reset_scroll = true;
        self.refresh();
    }

    fn regather(&mut self) {
        let Some(v) = &mut self.people else { return };
        let mut shown: HashMap<u64, u64> = self.items.iter().map(|i| (i.id, i.id)).collect();
        shown.extend(self.pairs.iter().map(|(front, behind)| (behind.id, *front)));
        v.people = gather(&v.groups, &v.names, &v.hidden, &shown);
        if v.demo && v.chosen.is_none() {
            let first = v.people.iter().find(|p| p.name.is_empty() && !p.hidden).map(|p| (p.key.clone(), String::new()));
            v.choose(first);
        }
        if v.chosen.as_ref().is_some_and(|c| !v.people.iter().any(|p| p.key == *c)) {
            v.choose(None);
        }
        v.also.retain(|k| v.people.iter().any(|p| p.key == *k));
        if self.viewer.is_none() {
            self.refresh();
        }
    }

    pub fn find_people(&mut self, ctx: &egui::Context) {
        let Some(v) = &mut self.people else { return };
        while let Ok((id, px)) = v.drawn.1.try_recv() {
            v.drawing = v.drawing.saturating_sub(1);
            let tex = px.map(|p| ctx.load_texture("face", egui::ColorImage::new(p.size, p.px), egui::TextureOptions::LINEAR));
            v.pics.insert(id, tex);
        }
        if !self.set.people {
            return;
        }
        if !v.asked && !self.scanning
            && let (Some(helper), Some(dir)) = (helper(), folder())
        {
            v.asked = true;
            let behind: HashSet<u64> = self.pairs.values().map(|i| i.id).collect();
            let items: Vec<_> = self.items.iter().filter(|i| i.kind != Kind::Video && !behind.contains(&i.id)).cloned().collect();
            let (tx, inbox) = channel();
            let (stop, child) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
            v.job = Some(Job { inbox, stop: stop.clone(), child: child.clone() });
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                // One at a time: two would write into the same data.
                static ALONE: Mutex<()> = Mutex::new(());
                let _alone = ALONE.lock();
                let tell = |n| {
                    let _ = tx.send(n);
                    ctx.request_repaint();
                };
                if !stop.load(Ordering::Relaxed) && work(helper, &dir, &items, &child, &stop, &tell).is_none() && !stop.load(Ordering::Relaxed) {
                    tell(News::Failed);
                }
                end(&child);
                drop(tx);
                ctx.request_repaint();
            });
        }
        let mut new = None;
        if let Some(j) = &v.job {
            loop {
                match j.inbox.try_recv() {
                    Ok(News::Left(n)) => v.left = n,
                    Ok(News::Found(g)) => new = Some(g),
                    Ok(News::Failed) => v.failed = true,
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        (v.job, v.left) = (None, 0);
                        break;
                    }
                }
            }
        }
        if let Some(g) = new {
            v.regroup(g);
            if v.learn() {
                // When it can't be saved, the names are learned again next time.
                let _ = folder().is_some_and(|d| save_names(&d, &v.names));
            }
            self.who = None;
            self.regather();
        }
        self.draw_faces(ctx);
    }

    fn draw_faces(&mut self, ctx: &egui::Context) {
        let Some(v) = &mut self.people else { return };
        if v.drawing > 0 {
            return;
        }
        let faces: Vec<Face> = v.people.iter().filter(|p| v.all || !p.hidden).map(|p| &p.face).filter(|f| !v.pics.contains_key(&f.id)).take(12).cloned().collect();
        if faces.is_empty() {
            return;
        }
        let items: HashMap<u64, &Arc<Item>> = self.items.iter().map(|i| (i.id, i)).collect();
        let todo: Vec<_> = faces.into_iter().map(|f| (items.get(&f.photo).map(|i| (*i).clone()), f)).collect();
        v.drawing = todo.len();
        let (tx, ctx) = (v.drawn.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            for (i, f) in todo {
                let px = i.and_then(|i| picture(&i)).and_then(|p| portrait(&p, f.area));
                if tx.send((f.id, px)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    /// Faces are still being looked for; only the check screenshot waits for it.
    pub fn finding_people(&self) -> bool {
        self.set.people && self.people.as_ref().is_some_and(|v| !v.failed && (!v.asked || v.job.is_some() || v.drawing > 0))
    }

    fn forget_people(&mut self) {
        // Ends the helper first, so that it does not write into what is being deleted.
        self.people = None;
        self.who = None;
        self.set.people = false;
        let gone = folder().is_none_or(|d| !d.exists() || std::fs::remove_dir_all(d).is_ok());
        self.say(if gone { tr("Faces and names are deleted") } else { tr("The faces couldn't be deleted") }.to_owned());
        self.refresh();
    }

    /// The strip with people above the photos.
    pub fn people_panel(&mut self, ui: &mut egui::Ui) {
        if self.people.is_none() {
            return;
        }
        Panel::top("people").frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(12, 8))).show(ui, |ui| {
            if !self.set.people {
                ui.horizontal(|ui| {
                    ui.label(tr("Blesk finds faces and puts photos of the same person together. Everything stays on this Mac and can be deleted at any time."));
                    if ui.button(tr("Find people")).clicked() {
                        self.set.people = true;
                    }
                });
                return;
            }
            self.people_head(ui);
            self.people_strip(ui);
        });
    }

    fn people_head(&mut self, ui: &mut egui::Ui) {
        let Some(v) = &mut self.people else { return };
        let (mut name, mut back, mut forget) = (None, false, false);
        ui.horizontal(|ui| {
            let chosen = v.chosen.as_ref().and_then(|c| v.people.iter().find(|p| p.key == *c)).map(|p| (p.key.clone(), p.name.clone()));
            if let Some((key, own)) = chosen {
                let given = v.name_field(ui, &own);
                let join = !v.also.is_empty();
                let label = if join { tr("Join into one") } else { tr("Save") };
                let save = (join && !v.typed.trim().is_empty() || !join && v.typed.trim() != own) && ui.button(label).clicked();
                name = given.or_else(|| save.then(|| v.typed.clone())).filter(|n| if join { !n.trim().is_empty() } else { n.trim() != own }).map(|n| (key, n));
                back = v.before.is_some() && ui.button(tr("Undo")).clicked();
                ui.label(egui::RichText::new(if join { trf("{} chosen, one name joins them", &[&(v.also.len() + 1)]) } else { tr("⌘ click chooses more faces of the same person").to_owned() }).size(12.0).color(WEAK));
            } else {
                let t = if v.failed {
                    tr("People couldn't be found").to_owned()
                } else if v.left > 0 {
                    trf("Looking for faces, {} photos left", &[&v.left])
                } else if v.job.is_some() || !v.asked {
                    tr("Looking for faces…").to_owned()
                } else if v.people.is_empty() {
                    tr("Nobody is in more than one photo here").to_owned()
                } else {
                    tr("Click a face to see all photos of that person").to_owned()
                };
                ui.label(egui::RichText::new(t).color(WEAK));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = ui.small_button("…");
                egui::Popup::menu(&b).show(|ui| {
                    let many = v.people.iter().filter(|p| p.hidden).count();
                    if many > 0 {
                        ui.checkbox(&mut v.all, trf("Show hidden people ({})", &[&many]));
                        ui.separator();
                    }
                    forget = ui.button(tr("Delete all faces and names")).clicked();
                });
            });
        });
        if back || name.is_some() {
            v.listed = false;
            let ok = match name {
                Some((key, n)) => v.rename(&key, &n),
                None => v.take_back(),
            };
            self.who = None;
            self.regather();
            if !ok {
                self.say(tr("The name couldn't be saved").to_owned());
            }
        }
        if forget {
            self.forget_people();
        }
    }

    fn people_strip(&mut self, ui: &mut egui::Ui) {
        let Some(v) = &mut self.people else { return };
        if v.people.is_empty() {
            return;
        }
        let (mut pick, mut more, mut hide) = (None, None, None);
        ui.add_space(4.0);
        ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for p in v.people.iter().filter(|p| v.all || !p.hidden) {
                    let (r, resp) = ui.allocate_exact_size(vec2(82.0, 104.0), Sense::click());
                    if !ui.is_rect_visible(r) {
                        continue;
                    }
                    let on = v.chosen.as_ref() == Some(&p.key) || v.also.contains(&p.key);
                    if on || resp.hovered() {
                        ui.painter().rect_filled(r, 6.0, if on { PICKED } else { HOVER });
                    }
                    let c = pos2(r.center().x, r.top() + 36.0);
                    let round = Rect::from_center_size(c, vec2(64.0, 64.0));
                    match v.pics.get(&p.face.id).and_then(Option::as_ref) {
                        Some(t) => egui::Image::new((t.id(), round.size())).corner_radius(32).tint(Color32::from_white_alpha(if p.hidden { 70 } else { 255 })).paint_at(ui, round),
                        None => {
                            ui.painter().circle_filled(c, 32.0, RAISED);
                        }
                    }
                    if on {
                        ui.painter().circle_stroke(c, 32.5, Stroke::new(2.0, ACCENT));
                    }
                    let line = |y: f32| Rect::from_center_size(pos2(r.center().x, r.top() + y), vec2(78.0, 14.0));
                    let name = if p.hidden { tr("Hidden") } else if p.name.is_empty() { tr("No name") } else { &p.name };
                    kit::text_in(ui.painter(), line(79.0), Align2::CENTER_CENTER, name, 12.0, if p.name.is_empty() { WEAK } else { TEXT });
                    kit::text_in(ui.painter(), line(94.0), Align2::CENTER_CENTER, &lang::count(p.photos.len(), "photo|photos"), 11.0, Color32::from_gray(120));
                    if resp.clicked() && ui.input(|i| i.modifiers.command) {
                        more = Some((p.key.clone(), p.name.clone()));
                    } else if resp.clicked() {
                        let only = on && v.also.is_empty();
                        pick = Some((!only).then(|| (p.key.clone(), p.name.clone())));
                    }
                    if p.name.is_empty() {
                        resp.context_menu(|ui| {
                            if ui.button(if p.hidden { tr("Show again") } else { tr("Hide this person") }).clicked() {
                                hide = Some((p.key.clone(), !p.hidden));
                            }
                        });
                    }
                }
            });
        });
        if let Some((key, h)) = hide {
            let ok = v.hide(&key, h);
            self.regather();
            self.say(if !ok { tr("The name couldn't be saved") } else if h { tr("Hidden, the … menu on the right shows hidden people again") } else { tr("Shown again") });
            return;
        }
        if pick.is_some() || more.is_some() {
            match more {
                Some((key, name)) => v.choose_also(key, name),
                None => v.choose(pick.flatten()),
            }
            self.reset_scroll = true;
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(id: &str, photo: u64, size: f32) -> Face {
        Face { id: id.into(), photo, area: [0.1, 0.1, size, size] }
    }

    #[test]
    fn answers_of_the_helper() {
        let (g, f) = face_line("42\tface_7\t00000000000000ff\t0.1 0.2 0.3 0.4").unwrap();
        assert_eq!((g, f), ("42", Face { id: "face_7".into(), photo: 255, area: [0.1, 0.2, 0.3, 0.4] }));
        assert!(face_line("42\tface_7\tff\t0.1 0.2").is_none() && face_line("").is_none());
    }

    #[test]
    fn people_in_the_folder() {
        let groups = vec![
            ("1".to_owned(), vec![face("a", 1, 0.1), face("b", 2, 0.3), face("c", 9, 0.9)]),
            ("2".to_owned(), vec![face("d", 3, 0.2)]),
            ("3".to_owned(), vec![face("e", 4, 0.2)]),
        ];
        // Photo 2 is hidden behind 5, photo 9 is elsewhere.
        let shown = HashMap::from([(1, 1), (2, 5), (3, 3), (4, 4)]);
        let all = gather(&groups, &[], &HashSet::new(), &shown);
        assert_eq!(all.len(), 1, "those from a single photo are left out");
        assert_eq!((&all[0].photos, all[0].face.id.as_str()), (&HashSet::from([1, 5]), "b"));
        // The same name joins two groups.
        let names = vec![("Eva".to_owned(), vec!["a".to_owned(), "d".to_owned()])];
        let all = gather(&groups, &names, &HashSet::new(), &shown);
        assert_eq!((all.len(), all[0].name.as_str(), all[0].photos.len()), (1, "Eva", 3));
    }

    #[test]
    fn names_stay_with_faces() {
        // What a failed run left behind.
        let _ = std::fs::remove_dir_all(folder().unwrap());
        let mut v = View::new();
        v.groups = vec![("1".into(), vec![face("a", 1, 0.1), face("b", 2, 0.1)]), ("2".into(), vec![face("c", 3, 0.1)])];
        assert!(v.rename("\t1", "  Eva   Malá "));
        assert_eq!(v.chosen.as_deref(), Some("Eva Malá"));
        assert!(v.rename("\t2", "Eva Malá"));
        assert_eq!((v.names.len(), v.names[0].1.len()), (1, 3));
        // People joined by mistake come apart again; other capitals are not another person.
        assert!(v.take_back());
        assert_eq!((v.chosen.as_deref(), v.names[0].1.len()), (Some("\t2"), 2));
        assert!(v.rename("\t2", "eva malá"));
        assert_eq!((v.names.len(), v.names[0].1.len(), v.chosen.as_deref()), (1, 3, Some("Eva Malá")));
        // Several chosen faces get one name at once, and it can be taken back.
        v.rename("Eva Malá", "");
        v.choose_also("\t1".into(), String::new());
        v.choose_also("\t2".into(), String::new());
        assert!(v.rename("\t1", "Eva Malá") && v.also.is_empty() && v.names[0].1.len() == 3);
        assert!(v.take_back() && v.names.is_empty() && v.also == ["\t2"]);
        assert!(v.rename("\t1", "Eva Malá"));
        // A new photo of hers learns the name; a stranger can be hidden and stays so.
        v.groups[0].1.push(face("face_00000000000000ff_0_AB", 255, 0.1));
        v.groups.push(("3".into(), vec![face("s", 4, 0.1), face("t", 5, 0.1)]));
        assert!(v.learn() && !v.learn());
        assert!(save_names(&folder().unwrap(), &v.names));
        assert_eq!(who(), HashMap::from([(255, vec!["Eva Malá".to_owned()])]));
        assert!(v.hide("\t3", true));
        let all = gather(&v.groups, &v.names, &load_hidden(&folder().unwrap()), &HashMap::from([(1, 1), (4, 4), (5, 5)]));
        assert_eq!(all.iter().map(|p| (p.name.as_str(), p.hidden)).collect::<Vec<_>>(), [("", true), ("Eva Malá", false)]);
        assert!(v.hide("\t3", false) && load_hidden(&folder().unwrap()).is_empty());
        v.groups.pop();
        v.groups[0].1.pop();
        // A name being written survives another look at the faces.
        let mut w = View::new();
        w.names.clear();
        w.groups = vec![("1".into(), vec![face("a", 1, 0.1), face("b", 2, 0.1)]), ("2".into(), vec![face("c", 3, 0.1)])];
        w.choose(Some(("\t1".into(), String::new())));
        w.typed = "Ev".into();
        w.regroup(vec![("1".into(), vec![face("c", 3, 0.1)]), ("9".into(), vec![face("b", 2, 0.1), face("d", 4, 0.1)])]);
        assert_eq!((w.chosen.as_deref(), w.typed.as_str()), (Some("\t9"), "Ev"));
        // After adding photos the group has another mark, the name stays.
        v.groups[0].0 = "77".into();
        let dir = folder().unwrap();
        assert_eq!(gather(&v.groups, &load_names(&dir), &HashSet::new(), &HashMap::from([(1, 1), (2, 2), (3, 3)]))[0].name, "Eva Malá");
        assert!(v.rename("Eva Malá", ""));
        assert!(v.names.is_empty() && load_names(&dir).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The way a person does it: with the mouse, with arrows and by writing.
    #[test]
    fn name_is_picked_from_the_list() {
        use egui::{Event, Key, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        let mut v = View::new();
        v.names = [("Eva", 5), ("Tomáš", 2), ("Ivan", 1)].map(|(n, f)| (n.to_owned(), vec![String::new(); f])).into();
        let mut frame = |v: &mut View, events: Vec<Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
            let mut got = None;
            let _ = ctx.run_ui(input, |ui| got = got.take().or(v.name_field(ui, "")));
            got
        };
        let key = |key| vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
        let open = |v: &mut View, frame: &mut dyn FnMut(&mut View, Vec<Event>) -> Option<String>| {
            v.choose(Some(("\t1".into(), String::new())));
            (0..3).for_each(|_| assert_eq!(frame(v, vec![]), None));
            assert!(v.listed, "it opens for one without a name");
        };
        // Arrows and Enter.
        open(&mut v, &mut frame);
        frame(&mut v, key(Key::ArrowDown));
        frame(&mut v, key(Key::ArrowDown));
        assert_eq!(frame(&mut v, key(Key::Enter)).as_deref(), Some("Tomáš"));
        // The beginning of a name written without diacritics.
        open(&mut v, &mut frame);
        frame(&mut v, vec![Event::Text("tom".into())]);
        frame(&mut v, key(Key::ArrowDown));
        assert_eq!(frame(&mut v, key(Key::Enter)).as_deref(), Some("Tomáš"));
        // A new name stays as it was written.
        open(&mut v, &mut frame);
        frame(&mut v, vec![Event::Text("Iva".into())]);
        assert_eq!(frame(&mut v, key(Key::Enter)).as_deref(), Some("Iva"));
        // A click into the list, and one outside that only closes it.
        let press = |at, pressed| vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }];
        for (at, name) in [(pos2(60.0, 90.0), Some("Tomáš")), (pos2(700.0, 500.0), None)] {
            open(&mut v, &mut frame);
            frame(&mut v, vec![Event::PointerMoved(at)]);
            let down = frame(&mut v, press(at, true));
            let up = frame(&mut v, press(at, false));
            assert_eq!(down.or(up).as_deref(), name);
            assert!(!v.listed);
        }
    }

    #[test]
    fn known_names_are_offered() {
        let names: Names = [("Ján Malý", 1), ("Eva Malá", 5), ("Tomáš", 2), ("Žofia", 9)].map(|(n, f)| (n.to_owned(), vec![String::new(); f])).into();
        assert_eq!(offer(&names, "", ""), ["Žofia", "Eva Malá", "Tomáš", "Ján Malý"]);
        assert_eq!(offer(&names, "mal", ""), ["Eva Malá", "Ján Malý"]);
        assert_eq!(offer(&names, " zof", ""), ["Žofia"]);
        // Those where it is only inside a word come last, and nobody is offered their own name.
        assert_eq!(offer(&names, "a", ""), ["Žofia", "Eva Malá", "Tomáš", "Ján Malý"].map(str::to_owned));
        assert_eq!(offer(&names, "Tomáš", "Tomáš"), ["Žofia", "Eva Malá", "Ján Malý"]);
        assert!(offer(&names, "xyz", "").is_empty());
    }

    #[test]
    fn edited_photo_stays_with_its_person() {
        let mut v = View::new();
        v.groups = vec![("1".into(), vec![face("a", 1, 0.1), face("b", 2, 0.3)])];
        v.people = gather(&v.groups, &[], &HashSet::new(), &HashMap::from([(1, 1), (2, 2)]));
        v.carry(2, 7);
        assert_eq!((&v.people[0].photos, v.people[0].face.photo, v.groups[0].1[1].photo), (&HashSet::from([1, 7]), 7, 7));
    }

    #[test]
    fn portrait_stays_inside() {
        let px = mac::Pixels { size: [100, 60], px: vec![Color32::WHITE; 6000] };
        for area in [[0.0, 0.0, 0.2, 0.3], [0.9, 0.9, 0.1, 0.1], [0.0, 0.0, 1.0, 1.0]] {
            let p = portrait(&px, area).unwrap();
            assert!(p.size[0] == p.size[1] && p.px.len() == p.size[0] * p.size[1]);
        }
        assert!(portrait(&px, [0.5, 0.5, 0.01, 0.01]).is_none());
    }
}
