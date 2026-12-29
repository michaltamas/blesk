//! Languages of the app.
//!
//! The English text in the code is the key, translations live in `src/lang/*.txt` as
//! `English = translation`, one per line. Adding a language: a new file, a line in `Lang::ALL`,
//! `Lang::code` and `TABLES`; the tests at the bottom say what is still missing.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Lang {
    #[default]
    En,
    Sk,
    Cs,
    De,
}

type Table = HashMap<&'static str, &'static str>;

static NOW: AtomicU8 = AtomicU8::new(Lang::En as u8);
/// In the order of `Lang::ALL`; English needs no table.
static TABLES: [LazyLock<Table>; 4] = [
    LazyLock::new(Table::new),
    LazyLock::new(|| parse(include_str!("lang/sk.txt"))),
    LazyLock::new(|| parse(include_str!("lang/cs.txt"))),
    LazyLock::new(|| parse(include_str!("lang/de.txt"))),
];

fn parse(text: &'static str) -> Table {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(" = ")).collect()
}

impl Lang {
    /// Every language under its own name, so that anyone finds theirs.
    pub const ALL: [(Lang, &'static str); 4] =
        [(Lang::En, "English"), (Lang::Sk, "Slovenčina"), (Lang::Cs, "Čeština"), (Lang::De, "Deutsch")];

    /// Short name for the settings file.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Sk => "sk",
            Lang::Cs => "cs",
            Lang::De => "de",
        }
    }

    pub fn from_code(s: &str) -> Option<Lang> {
        Self::ALL.iter().map(|l| l.0).find(|l| l.code() == s)
    }

    fn tr(self, key: &'static str) -> &'static str {
        let own = || key.split_once("##").map_or(key, |k| k.0);
        if self == Lang::En { own() } else { TABLES[self as usize].get(key).copied().unwrap_or_else(own) }
    }

    /// Which of the forms split by `|` belongs to the number.
    fn form(self, n: usize) -> usize {
        match (self, n) {
            (_, 1) => 0,
            (Lang::Sk | Lang::Cs, 2..=4) | (Lang::En | Lang::De, _) => 1,
            _ => 2,
        }
    }

    fn count(self, n: usize, key: &'static str) -> String {
        let text = self.tr(key);
        let word = text.split('|').nth(self.form(n)).unwrap_or(text);
        let gap = match self {
            Lang::En => ',',
            Lang::De => '.',
            Lang::Sk | Lang::Cs => '\u{a0}',
        };
        let mut s = n.to_string();
        let mut i = s.len();
        while i > 3 {
            i -= 3;
            s.insert(i, gap);
        }
        format!("{s} {word}")
    }

    fn decimal(self, s: String) -> String {
        if self == Lang::En { s } else { s.replace('.', ",") }
    }

    fn date(self, [y, m, d, h, min]: [u32; 5]) -> String {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        match self {
            Lang::En => {
                let month = (m as usize).checked_sub(1).and_then(|m| MONTHS.get(m)).copied().unwrap_or("?");
                format!("{d} {month} {y} {h}:{min:02}")
            }
            Lang::Sk | Lang::Cs => format!("{d}. {m}. {y} {h}:{min:02}"),
            Lang::De => format!("{d}.{m}.{y} {h}:{min:02}"),
        }
    }
}

pub fn now() -> Lang {
    Lang::ALL[NOW.load(Ordering::Relaxed) as usize].0
}

pub fn set(l: Lang) {
    // Tests run side by side and must not change the language under each other.
    if !cfg!(test) {
        NOW.store(l as u8, Ordering::Relaxed);
    }
}

/// The text in the language of the app. What follows `##` in the key only tells apart
/// English words that other languages translate in several ways; it is never shown.
pub fn tr(key: &'static str) -> &'static str {
    now().tr(key)
}

/// A text with `{}` places filled in order.
pub fn trf(key: &'static str, values: &[&dyn Display]) -> String {
    fill(tr(key), values)
}

fn fill(text: &str, values: &[&dyn Display]) -> String {
    let mut values = values.iter();
    let mut parts = text.split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for p in parts {
        if let Some(v) = values.next() {
            out += &v.to_string();
        }
        out += p;
    }
    out
}

/// Marks a text in a constant table; it is translated by `tr` only where it is shown.
pub const fn mark(key: &'static str) -> &'static str {
    key
}

/// "1 photo", "2,101 photos"; the key holds the forms split by `|`.
pub fn count(n: usize, key: &'static str) -> String {
    now().count(n, key)
}

/// A finished number with the decimal mark of the language.
pub fn decimal(s: String) -> String {
    now().decimal(s)
}

/// The percent sign the way it is written after a number.
pub fn percent() -> &'static str {
    if now() == Lang::En { "%" } else { " %" }
}

/// Year, month, day, hour and minute.
pub fn date(parts: [u32; 5]) -> String {
    now().date(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Texts the sources ask for: the first string after `tr(`, `trf(`, `mark(` and in `count(`.
    fn asked() -> BTreeSet<String> {
        let mut all = BTreeSet::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let f = f.unwrap().path();
            if f.extension().is_none_or(|x| x != "rs") || f.ends_with("lang.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            let text = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for start in ["tr(", "trf(", "mark("] {
                for (at, _) in text.match_indices(start) {
                    let inside = text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                    // Anything else than a text is a variable whose text is marked elsewhere.
                    if let Some(rest) = text[at + start.len()..].trim_start().strip_prefix('"').filter(|_| !inside) {
                        all.insert(literal(rest));
                    }
                }
            }
            for (at, _) in text.match_indices("lang::count(") {
                let rest = &text[at..];
                let rest = &rest[..rest.find('\n').unwrap()];
                all.insert(literal(rest.split_once(", \"").expect("the key is on the same line").1));
            }
        }
        all
    }

    fn literal(s: &str) -> String {
        let s = &s[..s.find('"').unwrap()];
        assert!(!s.contains('\\'), "escapes are not supported in translated texts: {s}");
        s.to_owned()
    }

    #[test]
    fn every_language_has_every_text() {
        let asked = asked();
        assert!(asked.len() > 250, "the search in the sources works");
        for (l, name) in &Lang::ALL[1..] {
            let table = &TABLES[*l as usize];
            let missing: Vec<_> = asked.iter().filter(|k| !table.contains_key(k.as_str())).collect();
            assert!(missing.is_empty(), "{name} is missing {missing:#?}");
            let unused: Vec<_> = table.keys().filter(|k| !asked.contains(**k)).collect();
            assert!(unused.is_empty(), "{name} has unused {unused:#?}");
            for (k, v) in table.iter() {
                assert_eq!(k.matches("{}").count(), v.matches("{}").count(), "{name}: {k}");
                assert!(!v.trim().is_empty() && !v.contains("##"), "{name}: {k}");
                if k.contains('|') {
                    let forms = if matches!(l, Lang::De) { 2 } else { 3 };
                    assert_eq!(v.split('|').count(), forms, "{name}: {k}");
                }
            }
        }
    }

    #[test]
    fn no_text_is_twice_in_a_file() {
        for text in [include_str!("lang/sk.txt"), include_str!("lang/cs.txt"), include_str!("lang/de.txt")] {
            let lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
            assert_eq!(lines.count(), parse(text).len());
        }
    }

    #[test]
    fn languages() {
        assert_eq!(Lang::default(), Lang::En);
        for (l, _) in Lang::ALL {
            assert_eq!(Lang::from_code(l.code()), Some(l));
            assert_eq!(Lang::ALL[l as usize].0, l);
        }
        assert_eq!(Lang::from_code("xx"), None);
        assert_eq!((Lang::En.tr("Crop##verb"), Lang::Sk.tr("Crop##verb"), Lang::Sk.tr("Crop")), ("Crop", "Orezať", "Orez"));
        assert_eq!(Lang::Sk.tr("Not in the table"), "Not in the table");
        assert_eq!(fill("{} of {}", &[&2, &"five"]), "2 of five");
    }

    #[test]
    fn numbers_and_dates() {
        let photos = |l: Lang, n| l.count(n, "photo|photos");
        assert_eq!([1, 2, 0].map(|n| photos(Lang::En, n)), ["1 photo", "2 photos", "0 photos"]);
        assert_eq!([1, 3, 5].map(|n| photos(Lang::Sk, n)), ["1 fotka", "3 fotky", "5 fotiek"]);
        assert_eq!(photos(Lang::En, 1_234_567), "1,234,567 photos");
        assert_eq!(photos(Lang::Sk, 2101), "2\u{a0}101 fotiek");
        assert_eq!(photos(Lang::De, 2101), "2.101 Fotos");
        assert_eq!((Lang::En.decimal("1.5".into()), Lang::Cs.decimal("1.5".into())), ("1.5".into(), "1,5".into()));
        let d = [2024, 5, 1, 12, 3];
        assert_eq!([Lang::En, Lang::Sk, Lang::De].map(|l| l.date(d)), ["1 May 2024 12:03", "1. 5. 2024 12:03", "1.5.2024 12:03"]);
        assert_eq!(Lang::En.date([2024, 0, 1, 0, 0]), "1 ? 2024 0:00");
    }
}
