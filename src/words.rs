//! Keywords and descriptions: written with the photo the way Lightroom and other programs do it, and searched.

use crate::app::App;
use crate::decode::Meta;
use crate::kit;
use crate::lang::{self, tr, trf};
use crate::scan::{Item, fold};
use crate::settings::{self, Change, Settings};
use eframe::egui;
use std::collections::HashMap;
use std::sync::Arc;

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

/// Does the photo match all the words? `texts` are keywords and descriptions, `meta` the camera and the lens.
pub fn hit(words: &[String], i: &Item, texts: &HashMap<u64, String>, meta: &HashMap<u64, Meta>) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = texts.get(&i.id).map_or("", String::as_str);
    let more = meta.get(&i.id).and_then(|m| m.more.as_deref());
    // Names of cameras are plain letters, only their case matters.
    let gear = more.map(|m| format!("{} {}", m.camera, m.lens).to_lowercase()).unwrap_or_default();
    words.iter().all(|w| i.fold.contains(w) || text.contains(w) || gear.contains(w))
}

impl App {
    pub fn ask_words(&mut self, items: Vec<Arc<Item>>) {
        let Some(first) = items.first().map(settings_of) else { return };
        let all: Vec<_> = items.iter().map(settings_of).collect();
        let common: Vec<String> = first.words.iter().filter(|w| all.iter().all(|s| s.words.contains(w))).cloned().collect();
        let mixed = all.iter().any(|s| s.caption != first.caption);
        let caption = if mixed { String::new() } else { first.caption.clone() };
        self.wording = Some(Form { items, text: common.join(", "), caption: caption.clone(), before: (common, caption), mixed, fresh: true });
    }

    pub fn words_window(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.wording.take() else { return };
        let (mut go, mut stop) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("words")).show(ctx, |ui| {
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
            ui.add_space(8.0);
            ui.label(tr("Description"));
            let hint = if f.mixed { tr("The photos have different descriptions, they stay unless you write a new one") } else { "" };
            ui.add(egui::TextEdit::multiline(&mut f.caption).desired_rows(3).desired_width(f32::INFINITY).hint_text(hint));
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
        let i = crate::scan::make_item("/x/DSC1.arw".into(), 1, 1, 1, 1, false).unwrap();
        let s = Settings { words: Arc::new(list("Vysoké Tatry")), caption: "Ráno".into(), ..Settings::default() };
        let texts = HashMap::from([(i.id, searchable(&s).unwrap())]);
        let more = crate::raw::More { camera: "ILCE-7RM3".into(), lens: "FE 85mm F1.8".into(), place: None };
        let meta = HashMap::from([(i.id, Meta { more: Some(Arc::new(more)), ..Meta::default() })]);
        let find = |t: &str| hit(&fold(t).split_whitespace().map(str::to_owned).collect::<Vec<_>>(), &i, &texts, &meta);
        assert!(find("tatry 85mm") && find("dsc1") && find("ráno ilce") && find(""));
        assert!(!find("tatry 35mm"));
        assert!(searchable(&Settings::default()).is_none());
    }
}
