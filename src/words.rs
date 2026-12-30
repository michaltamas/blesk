//! Keywords and descriptions: written with the photo the way Lightroom and other programs do it, and searched.

use crate::app::App;
use crate::content::{self, Ask, Content};
use crate::decode::Meta;
use crate::{kit, mac};
use crate::lang::{self, tr, trf};
use crate::scan::{Item, fold};
use crate::settings::{self, Change, Settings};
use eframe::egui;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// The window for one or more photos.
pub struct Form {
    items: Vec<Arc<Item>>,
    text: String,
    caption: String,
    /// Keywords all the photos had and the description they shared, at opening.
    before: (Vec<String>, String),
    /// The photos have different descriptions; an empty field leaves them alone.
    mixed: bool,
    fresh: bool,
    /// Suggestions being made and those that have arrived.
    asked: Option<Receiver<Ideas>>,
    ideas: Ideas,
}

/// Suggested keywords and a description.
#[derive(Default)]
struct Ideas {
    words: Vec<String>,
    caption: Option<String>,
}

/// Keywords from what the system sees at once, then a description by the language model of macOS 27.
fn think(items: &[Arc<Item>], tell: &dyn Fn(Ideas)) {
    let mut words: Vec<String> = Vec::new();
    let add = |all: &mut Vec<String>, new: Vec<String>| {
        for w in new {
            if !all.iter().any(|o| fold(o) == fold(&w)) {
                all.push(w);
            }
        }
    };
    let mut first = None;
    for i in items.iter().take(6) {
        let Some(px) = content::picture(i) else { continue };
        add(&mut words, content::keywords(&Content::see(&px)));
        first.get_or_insert((px, i));
    }
    tell(Ideas { words: words.clone(), caption: None });
    let [_] = items else { return };
    let (Some((px, i)), Some(helper)) = (first, crate::people::helper()) else { return };
    let file = std::env::temp_dir().join(format!("blesk-describe-{}-{:016x}.jpg", std::process::id(), i.id));
    let way = mac::Way { kind: "public.jpeg", quality: 0.85, srgb: true, data: false, place: false };
    if mac::save_as(&px.shrunk(1024), &i.path, &file, &way) {
        // The model does not know Slovak or Czech; English words are translated by the dictionary.
        let german = lang::now() == lang::Lang::De;
        let known = german || lang::now() == lang::Lang::En;
        let answer = describe(helper, if german { "German" } else { "English" }, &file);
        let more = answer.lines().filter_map(|l| l.strip_prefix("#K\t")).filter_map(|w| if known { Some(w.to_owned()) } else { content::translated(w) });
        add(&mut words, more.collect());
        let caption = answer.lines().find_map(|l| l.strip_prefix("#C\t")).filter(|c| !c.is_empty()).map(str::to_owned);
        tell(Ideas { words, caption });
    }
    let _ = std::fs::remove_file(&file);
}

/// What the helper wrote; empty when it did not answer in time.
fn describe(helper: &Path, language: &str, picture: &Path) -> String {
    use std::process::{Command, Stdio};
    let run = Command::new(helper).args(["describe", language]).arg(picture).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut run) = run else { return String::new() };
    let start = Instant::now();
    // The answer is a few lines, it fits into the pipe whole.
    while matches!(run.try_wait(), Ok(None)) {
        if start.elapsed() > Duration::from_secs(40) {
            let _ = run.kill();
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    run.wait_with_output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

impl Form {
    fn suggest(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        self.asked = Some(rx);
        let (items, ctx) = (self.items.clone(), ctx.clone());
        std::thread::spawn(move || {
            think(&items, &|i| {
                let _ = tx.send(i);
                ctx.request_repaint();
            });
            drop(tx);
            ctx.request_repaint();
        });
    }
}

fn split(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.split([',', ';', '\n']).map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|o| fold(o) == fold(w)) {
            out.push(w.to_owned());
        }
    }
    out
}

/// Keywords after the change; what only some of the photos have stays with them.
fn joined(own: &[String], before: &[String], now: &[String]) -> Vec<String> {
    let has = |l: &[String], w: &str| l.iter().any(|x| fold(x) == fold(w));
    let mut out: Vec<String> = own.iter().filter(|w| !has(before, w) || has(now, w)).cloned().collect();
    out.extend(now.iter().filter(|w| !has(own, w)).cloned());
    out
}

/// What the search looks through besides the name.
pub fn searchable(s: &Settings) -> Option<String> {
    (!s.words.is_empty() || !s.caption.is_empty()).then(|| fold(&format!("{} {}", s.words.join(" "), s.caption)))
}

/// Subfolders of the open folder with their names ready for searching: "rome 2023" finds photos from 2023/Rome.
pub fn places<'a>(words: &[Ask], items: &'a [Arc<Item>], root: &Path) -> HashMap<&'a Path, String> {
    let mut out = HashMap::new();
    if !words.is_empty() {
        let mut last = None;
        for p in items.iter().filter_map(|i| i.path.parent()) {
            // Photos of one folder follow each other.
            if last != Some(p) {
                last = Some(p);
                out.entry(p).or_insert_with(|| p.strip_prefix(root).map(|p| fold(&p.to_string_lossy())).unwrap_or_default());
            }
        }
    }
    out
}

/// Does the photo match all the words? `texts` are keywords and descriptions, `meta` the camera and the lens.
pub fn hit(
    words: &[Ask],
    i: &Item,
    texts: &HashMap<u64, String>,
    meta: &HashMap<u64, Meta>,
    contents: &HashMap<u64, Content>,
    places: &HashMap<&Path, String>,
    who: &HashMap<u64, Vec<String>>,
) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = texts.get(&i.id).map_or("", String::as_str);
    let place = i.path.parent().and_then(|p| places.get(p)).map_or("", String::as_str);
    let more = meta.get(&i.id).and_then(|m| m.more.as_deref());
    let content = contents.get(&i.id);
    let people = who.get(&i.id).map(|w| fold(&w.join(" "))).unwrap_or_default();
    // Names of cameras are plain letters, only their case matters.
    let gear = more.map(|m| format!("{} {}", m.camera, m.lens).to_lowercase()).unwrap_or_default();
    words.iter().all(|a| {
        let w = &a.word;
        i.fold.contains(w) || text.contains(w) || place.contains(w) || gear.contains(w) || people.contains(w) || content.is_some_and(|c| c.hit(a))
    })
}

impl App {
    pub fn ask_words(&mut self, items: Vec<Arc<Item>>) {
        let Some(first) = items.first().map(settings_of) else { return };
        let all: Vec<_> = items.iter().map(settings_of).collect();
        let common: Vec<String> = first.words.iter().filter(|w| all.iter().all(|s| s.words.contains(w))).cloned().collect();
        let mixed = all.iter().any(|s| s.caption != first.caption);
        let caption = if mixed { String::new() } else { first.caption.clone() };
        self.wording = Some(Form { items, text: common.join(", "), caption: caption.clone(), before: (common, caption), mixed, fresh: true, asked: None, ideas: Ideas::default() });
    }

    /// Suggestions are being made; only the check screenshot waits for it.
    pub fn suggesting(&self) -> bool {
        self.wording.as_ref().is_some_and(|f| f.asked.is_some())
    }

    pub fn demo_ideas(&mut self, ctx: &egui::Context, item: Arc<Item>) {
        self.ask_words(vec![item]);
        if let Some(f) = &mut self.wording {
            f.suggest(ctx);
        }
    }

    pub fn words_window(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.wording.take() else { return };
        let (mut go, mut stop) = (false, false);
        if let Some(r) = &f.asked {
            match r.try_recv() {
                Ok(i) => f.ideas = i,
                Err(TryRecvError::Disconnected) => f.asked = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let modal = egui::Modal::new(egui::Id::unique("words")).frame(kit::dialog(ctx, 22.0)).show(ctx, |ui| {
            ui.set_width(440.0);
            let title = match &f.items[..] {
                [one] => one.name.clone(),
                many => trf("Selected: {}", &[&lang::count(many.len(), "photo|photos")]),
            };
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.add_space(6.0);
            ui.label(tr("Keywords, separated by commas"));
            let e = ui.add(egui::TextEdit::singleline(&mut f.text).desired_width(f32::INFINITY));
            if std::mem::take(&mut f.fresh) {
                e.request_focus();
            }
            go = e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let now = split(&f.text);
            let known: Vec<_> = self.words_here.iter().filter(|w| !now.iter().any(|n| fold(n) == fold(w))).take(14).cloned().collect();
            if !known.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for w in known {
                        if ui.small_button(&w).clicked() {
                            f.text = now.iter().chain([&w]).cloned().collect::<Vec<_>>().join(", ");
                        }
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if f.asked.is_some() {
                    ui.spinner();
                }
                let ask = ui.add_enabled(f.asked.is_none(), egui::Button::new(tr("Suggest by the photo")));
                if ask.on_hover_text(tr("Keywords and a description of what is in the photo, found out on this Mac. Click those you want to use.")).clicked() {
                    f.suggest(ctx);
                }
                for w in f.ideas.words.iter().filter(|w| !now.iter().any(|n| fold(n) == fold(w))).take(16) {
                    if ui.small_button(egui::RichText::new(format!("+ {w}")).color(kit::ACCENT)).clicked() {
                        f.text = now.iter().chain([w]).cloned().collect::<Vec<_>>().join(", ");
                    }
                }
            });
            ui.add_space(8.0);
            ui.label(tr("Description"));
            let hint = if f.mixed { tr("The photos have different descriptions, they stay unless you write a new one") } else { "" };
            ui.add(egui::TextEdit::multiline(&mut f.caption).desired_rows(3).desired_width(f32::INFINITY).hint_text(hint));
            if let Some(c) = f.ideas.caption.clone().filter(|c| *c != f.caption) {
                let b = egui::Button::new(egui::RichText::new(format!("+ {c}")).size(12.0).color(kit::ACCENT)).wrap();
                if ui.add(b).on_hover_text(tr("Uses this description")).clicked() {
                    f.caption = c;
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go |= ui.button(tr("Save")).clicked();
                stop = ui.button(tr("Cancel")).clicked();
            });
        });
        if go {
            self.keep_words(&f);
        } else if !stop && !modal.should_close() {
            self.wording = Some(f);
        }
    }

    fn keep_words(&mut self, f: &Form) {
        let now = split(&f.text);
        let caption = f.caption.trim();
        for w in now.iter().rev() {
            self.words_here.retain(|x| fold(x) != fold(w));
            self.words_here.insert(0, w.clone());
        }
        for i in &f.items {
            let old = settings_of(i);
            let words = Some(joined(&old.words, &f.before.0, &now)).filter(|w| *w != *old.words).map(Arc::new);
            let caption = Some(caption.to_owned()).filter(|c| *c != old.caption && *c != f.before.1);
            if words.is_none() && caption.is_none() {
                continue;
            }
            let mut change = Change { words, caption, ..Change::default() };
            change.age = settings::expect(i, &change);
            self.learn_words(i.id, &settings_of(i));
            self.saver.send(i, change);
        }
        if !self.search.is_empty() {
            self.refresh();
        }
    }

    pub fn learn_words(&mut self, id: u64, s: &Settings) {
        for w in s.words.iter() {
            if self.words_here.len() < 200 && !self.words_here.contains(w) {
                self.words_here.push(w.clone());
            }
        }
        match searchable(s) {
            Some(t) => self.texts.insert(id, t),
            None => self.texts.remove(&id),
        };
    }

    /// The small window about a newer version, in the status bar.
    pub fn news(&mut self, ui: &mut egui::Ui) {
        let Some(v) = crate::news::found().filter(|v| self.set.updates && self.set.skipped != *v) else { return };
        let t = egui::RichText::new(trf("Blesk {} is out", &[&v])).size(12.0).color(kit::ACCENT);
        if ui.add(egui::Button::new(t).small()).on_hover_text(tr("Shows what is new and where to download it")).clicked() {
            crate::news::open(&v);
        }
        if ui.small_button("×").on_hover_text(tr("Don't remind me of this version")).clicked() {
            self.set.skipped = v;
        }
    }
}

fn settings_of(i: &Arc<Item>) -> Arc<Settings> {
    settings::known(i).unwrap_or_else(|| settings::of(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(t: &str) -> Vec<String> {
        split(t)
    }

    #[test]
    fn keywords_of_many_photos() {
        assert_eq!(list(" more, Tatry ,,more; MORE\nles"), ["more", "Tatry", "les"]);
        // The common word was removed and a new one added; the photo's own word stays.
        assert_eq!(joined(&list("leto, more"), &list("leto"), &list("zima")), ["more", "zima"]);
        assert_eq!(joined(&list("leto, more"), &list("leto"), &list("leto")), ["leto", "more"]);
        assert!(joined(&[], &[], &[]).is_empty());
    }

    #[test]
    fn search_looks_everywhere() {
        let i = crate::scan::make_item("/x/2023/Rím/DSC1.arw".into(), 1, 1, 1, 1, false).unwrap();
        let s = Settings { words: Arc::new(list("Vysoké Tatry")), caption: "Ráno".into(), ..Settings::default() };
        let texts = HashMap::from([(i.id, searchable(&s).unwrap())]);
        let more = crate::raw::More { camera: "ILCE-7RM3".into(), lens: "FE 85mm F1.8".into(), place: None };
        let meta = HashMap::from([(i.id, Meta { more: Some(Arc::new(more)), ..Meta::default() })]);
        let who = HashMap::from([(i.id, vec!["Eva Malá".to_owned(), "Žofia".to_owned()])]);
        let i = Arc::new(i);
        let items = [i.clone()];
        let find = |t: &str| {
            let words = crate::content::asked(t, false);
            hit(&words, &i, &texts, &meta, &HashMap::new(), &places(&words, &items, Path::new("/x")), &who)
        };
        assert!(find("tatry 85mm") && find("dsc1") && find("ráno ilce") && find(""));
        assert!(find("rim 2023 dsc1") && !find("rim 2024") && !find("x "), "names of subfolders, not of what is above");
        assert!(!find("tatry 35mm"));
        assert!(find("zofia tatry") && find("mala") && !find("eva 2024"), "people by their names");
        assert!(searchable(&Settings::default()).is_none());
    }
}
