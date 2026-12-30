//! State of the app: open folder, sorting, filter and selection.

use crate::lang::{self, Lang, mark, tr, trf};
use crate::decode::{Kind, Meta};
use crate::disk;
use crate::kit;
use crate::loader::Loader;
use crate::pick::{self, Step};
use crate::similar::{self, Place, Print};
use crate::rating::{Flag, Mark, Ratings, Stars};
use crate::scan::{Folder, Item, Msg, Scanner, hash, natural};
use crate::saver::Saver;
use crate::settings;
use crate::thumbs::Thumbs;
use crate::actions::{Outcome, Rename};
use crate::compare::{Compare, Marked};
use crate::tree::Tree;
use crate::viewer::Viewer;
use crate::{decode, export, import, thumbs};
use eframe::egui;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Atomic};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    Taken,
    Modified,
    Created,
    Added,
    Size,
    Type,
    Pixels,
    Rating,
    Random,
}

impl Sort {
    pub const ALL: [(Sort, &'static str, &'static str); 10] = [
        (Sort::Name, "name", mark("Name")),
        (Sort::Taken, "taken", mark("Date taken")),
        (Sort::Modified, "modified", mark("Date modified")),
        (Sort::Created, "created", mark("Date created")),
        (Sort::Added, "added", mark("Date added")),
        (Sort::Size, "size", mark("File size")),
        (Sort::Type, "type", mark("File type")),
        (Sort::Pixels, "pixels", mark("Photo dimensions")),
        (Sort::Rating, "rating", mark("Rating")),
        (Sort::Random, "random", mark("Random")),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL.iter().find(|s| s.0 == self).map_or("", |s| tr(s.2))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    All,
    Raw,
    Other,
    Kept,
    Rejected,
    Undecided,
    Edited,
    Untouched,
    Label(u8),
    Similar,
    Video,
    /// The best ones by the system's judgement, varied.
    Best,
    /// Taken through a dirty lens, a window or fog.
    Hazy,
}

impl Filter {
    pub const ALL: [(Filter, &'static str); 17] = [
        (Filter::All, mark("All photos")),
        (Filter::Raw, mark("RAW only")),
        (Filter::Other, mark("No RAW")),
        (Filter::Video, mark("Videos")),
        (Filter::Kept, mark("Kept")),
        (Filter::Rejected, mark("Rejected")),
        (Filter::Undecided, mark("Undecided")),
        (Filter::Edited, mark("Edited")),
        (Filter::Untouched, mark("Not edited")),
        (Filter::Label(1), mark("Red label")),
        (Filter::Label(2), mark("Yellow label")),
        (Filter::Label(3), mark("Green label")),
        (Filter::Label(4), mark("Blue label")),
        (Filter::Label(5), mark("Purple label")),
        (Filter::Similar, mark("Similar shots")),
        (Filter::Best, mark("Best photos")),
        (Filter::Hazy, mark("Smudge or haze")),
    ];
}

#[derive(Clone)]
pub struct Settings {
    pub grid: bool,
    pub thumb: f32,
    pub sort: Sort,
    pub desc: bool,
    pub strip: f32,
    pub folder: Option<PathBuf>,
    /// The person has already answered whether photos from Finder should open here.
    pub asked: bool,
    pub lang: Lang,
    /// A RAW and a JPG with the same name are one photo.
    pub pair: bool,
    /// Zoom and position stay when moving to another photo.
    pub hold: bool,
    /// Show which shots are similar.
    pub similar: bool,
    /// Mark similar shots where somebody has closed eyes.
    pub eyes: bool,
    /// Look for faces when the panel with people is open.
    pub people: bool,
    /// Search by what is in the photos.
    pub content: bool,
    /// Develop RAWs with the learned models of macOS when zoomed in the editor and when saving copies.
    pub learned: bool,
    /// Look for new versions once a day; when it was the last time and which version is not wanted.
    pub updates: bool,
    pub checked: i64,
    pub skipped: String,
    pub import_to: PathBuf,
    pub import_backup: Option<PathBuf>,
    pub import_twice: bool,
    pub import_layout: import::Layout,
    pub export: export::Recipe,
    /// Folders a person added to Favorites.
    pub pins: Vec<PathBuf>,
}

/// Offer to become the default app for photos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Offer {
    Hidden,
    Ask,
    Working,
    /// How many types could not be taken over.
    Done(usize),
}

impl Default for Settings {
    fn default() -> Self {
        Self { grid: true, thumb: 160.0, sort: Sort::Name, desc: false, strip: 128.0, folder: None, asked: false, lang: Lang::En, pair: true, hold: false, similar: false, eyes: false, content: false, people: false, learned: true, updates: true, checked: 0, skipped: String::new(),
            import_to: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Pictures"),
            import_backup: None,
            import_twice: false,
            import_layout: import::Layout::default(),
            export: export::Recipe::default(),
            pins: Vec::new(),
        }
    }
}

/// Range of the slider with thumbnail sizes.
pub const THUMB_MIN: f32 = 70.0;
pub const THUMB_MAX: f32 = 400.0;

fn settings_file() -> Option<PathBuf> {
    Some(disk::support_dir()?.join("settings.txt"))
}

impl Settings {
    fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            match k {
                "grid" => s.grid = v == "1",
                "desc" => s.desc = v == "1",
                "thumb" => {
                    if let Ok(x) = v.parse::<f32>() {
                        s.thumb = x.clamp(THUMB_MIN, THUMB_MAX);
                    }
                }
                "strip" => {
                    if let Ok(x) = v.parse::<f32>() {
                        s.strip = x.clamp(32.0, 128.0);
                    }
                }
                "sort" => {
                    if let Some(x) = Sort::ALL.iter().find(|x| x.1 == v) {
                        s.sort = x.0;
                    }
                }
                "pair" => s.pair = v == "1",
                "hold" => s.hold = v == "1",
                "similar" => s.similar = v == "1",
                "eyes" => s.eyes = v == "1",
                "people" => s.people = v == "1",
                "content" => s.content = v == "1",
                "learned" => s.learned = v == "1",
                "updates" => s.updates = v == "1",
                "checked" => s.checked = v.parse().unwrap_or(0),
                "skipped" => s.skipped = v.to_owned(),
                "asked" => s.asked = v == "1",
                "lang" => s.lang = Lang::from_code(v).unwrap_or_default(),
                "import-to" => s.import_to = v.into(),
                "import-backup" => s.import_backup = Some(v.into()),
                "import-twice" => s.import_twice = v == "1",
                "import-layout" => s.import_layout = import::Layout::from_code(v),
                "export" => s.export = export::Recipe::from_line(v).unwrap_or_default(),
                "pin" => s.pins.push(v.into()),
                "folder" => s.folder = Some(v.into()),
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        let sort = Sort::ALL.iter().find(|s| s.0 == self.sort).map_or("name", |s| s.1);
        let folder = self.folder.as_deref().and_then(Path::to_str).unwrap_or_default();
        let path = |p: &Path| p.to_str().filter(|t| !t.contains('\n')).map(str::to_owned);
        let mut more = format!("updates={}\nchecked={}\nskipped={}\n", self.updates as u8, self.checked, self.skipped);
        more += &format!("similar={}\neyes={}\ncontent={}\npeople={}\nlearned={}\nimport-twice={}\nimport-layout={}\n", self.similar as u8, self.eyes as u8, self.content as u8, self.people as u8, self.learned as u8, self.import_twice as u8, self.import_layout.code());
        for (k, p) in [("import-to", Some(&self.import_to)), ("import-backup", self.import_backup.as_ref())] {
            if let Some(t) = p.and_then(|p| path(p)) {
                more += &format!("{k}={t}\n");
            }
        }
        more.extend(self.pins.iter().filter_map(|p| path(p)).map(|p| format!("pin={p}\n")));
        more += &format!("export={}\n", self.export.line());
        format!(
            "grid={}\ndesc={}\nthumb={}\nstrip={}\nsort={sort}\nasked={}\nlang={}\npair={}\nhold={}\n{more}folder={folder}\n",
            self.grid as u8, self.desc as u8, self.thumb, self.strip, self.asked as u8, self.lang.code(), self.pair as u8, self.hold as u8
        )
    }

    pub fn load() -> Self {
        settings_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }
}

/// Background threads that find out one fact about every photo in the folder.
pub struct Indexer<T> {
    inbox: Receiver<Vec<T>>,
    stop: Arc<AtomicBool>,
}

impl<T> Drop for Indexer<T> {
    fn drop(&mut self) {
        self.stop.store(true, Atomic::Relaxed);
    }
}

impl<T> Indexer<T> {
    /// What has arrived and whether it is the end.
    pub fn take(&self) -> (Vec<T>, bool) {
        let mut got = Vec::new();
        loop {
            match self.inbox.try_recv() {
                Ok(part) => got.extend(part),
                Err(e) => return (got, e == std::sync::mpsc::TryRecvError::Disconnected),
            }
        }
    }
}

fn index<T: Send + 'static>(
    items: Vec<Arc<Item>>,
    ctx: egui::Context,
    read: fn(&Arc<Item>) -> Option<T>,
) -> Indexer<T> {
    index_as(items, ctx, read, false)
}

/// For long work nobody is waiting for: few threads that give way to everything else.
pub fn index_calmly<T: Send + 'static>(items: Vec<Arc<Item>>, ctx: egui::Context, read: fn(&Arc<Item>) -> Option<T>) -> Indexer<T> {
    index_as(items, ctx, read, true)
}

fn index_as<T: Send + 'static>(items: Vec<Arc<Item>>, ctx: egui::Context, read: fn(&Arc<Item>) -> Option<T>, calm: bool) -> Indexer<T> {
    let (tx, inbox) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let items = Arc::new(items);
    let at = Arc::new(AtomicUsize::new(0));
    // Only a few threads from the network, more would slow an older NAS down.
    let threads = if calm { 3 } else if items.iter().any(|i| i.remote) { 4 } else { thumbs::workers() };
    for _ in 0..threads {
        let (items, at, tx, stop, ctx) =
            (items.clone(), at.clone(), tx.clone(), stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            if calm {
                crate::mac::give_way();
            }
            let step = if calm { 8 } else { 32 };
            loop {
                let from = at.fetch_add(step, Atomic::Relaxed);
                if from >= items.len() || stop.load(Atomic::Relaxed) {
                    return;
                }
                let part = items[from..(from + step).min(items.len())]
                    .iter()
                    // Nothing more is read after leaving the folder.
                    .take_while(|_| !stop.load(Atomic::Relaxed))
                    .filter_map(read)
                    .collect();
                if tx.send(part).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }
    Indexer { inbox, stop }
}

fn read_meta(i: &Arc<Item>) -> Option<(u64, Meta)> {
    Some((i.id, disk::in_turn(i.remote, false, || decode::meta(i))?))
}

/// The thumbnail is usually saved already, so this is quick.
fn read_print(i: &Arc<Item>) -> Option<(u64, Arc<Print>)> {
    let made = std::panic::catch_unwind(|| thumbs::make(i, thumbs::Tier::Mini, disk::cache_dir().as_deref(), false, &|| true));
    Some((i.id, Arc::new(Print::new(&made.ok()??.0))))
}

fn read_eyes(i: &Arc<Item>) -> Option<(u64, similar::Seen)> {
    let made = std::panic::catch_unwind(|| decode::quick(i, 1600, None, &|| true).map(|d| similar::see(&d.px)));
    // One that can't be read has nothing to say either.
    Some((i.id, made.ok().flatten().unwrap_or_default()))
}

/// Has its own light, crop or anything else a person changed; the disk is not touched.
fn edited(i: &Item) -> bool {
    settings::known(i).is_some_and(|s| {
        let mut look = s.look.clone();
        // The camera writes down how it was held.
        look.shape.orientation = 0;
        look != Default::default()
    })
}

type Marks = (Arc<Item>, Arc<settings::Settings>);

/// Stars, the label and keywords written with the photo.
fn read_stars(i: &Arc<Item>) -> Option<Marks> {
    let s = settings::known(i).unwrap_or_else(|| disk::in_turn(i.remote, false, || settings::of(i)));
    (s.stars.is_some() || s.label.is_some() || !s.words.is_empty() || !s.caption.is_empty()).then(|| (i.clone(), s))
}

pub struct App {
    pub set: Settings,
    saved: String,
    pub scanner: Scanner,
    pub thumbs: Thumbs,
    pub loader: Loader,
    pub tree: Tree,
    pub viewer: Option<Viewer>,

    pub folder: PathBuf,
    ticket: u64,
    pub deep: bool,
    /// Photos of nested folders came and the list does not show them yet; when it was made last and how long it took.
    grown: bool,
    listed: (std::time::Instant, std::time::Duration),
    pub scanning: bool,
    pub unreadable: bool,
    pub folders: Vec<Folder>,
    pub items: Vec<Arc<Item>>,
    pub meta: HashMap<u64, Meta>,
    /// Details saved from last time; read in the background.
    stored_meta: Option<Receiver<HashMap<u64, Meta>>>,
    indexer: Option<Indexer<(u64, Meta)>>,
    star_reader: Option<Indexer<Marks>>,
    /// Stars from the photos changed a rating that is in the list.
    new_stars: bool,
    new_words: bool,
    /// Keywords and descriptions ready for searching, and words used here for the next photo.
    pub texts: HashMap<u64, String>,
    pub words_here: Vec<String>,
    pub wording: Option<crate::words::Form>,
    pub contents: crate::content::Contents,
    pub hazy: crate::smudge::Hazy,
    pub people: Option<crate::people::View>,
    /// Names of people in photos; read when they are needed.
    pub who: Option<HashMap<u64, Vec<String>>>,
    /// How much room saved previews take, counted when the settings are opened.
    pub room: crate::thumbs::Room,
    /// Subfolders are shown only because of the search.
    pub deep_search: bool,
    pub saver: Saver,
    /// Tiny versions of photos for finding similar ones, and the groups found.
    pub prints: HashMap<u64, Arc<Print>>,
    pub groups: HashMap<u64, Place>,
    printer: Option<Indexer<(u64, Arc<Print>)>>,
    /// Faces in similar shots, and the shots with closed eyes.
    pub seen: HashMap<u64, similar::Seen>,
    pub shut: HashSet<u64>,
    watcher: Option<Indexer<(u64, similar::Seen)>>,
    /// The present groups have been looked through.
    watched: bool,
    /// Prints have already been looked up for this content of the folder.
    printed: bool,
    /// Something has changed since the groups were computed.
    regroup: bool,
    grouping: bool,
    pub compare: Option<Compare>,
    /// Photos whose sharpness is still to be estimated.
    pub measure: Vec<Arc<Item>>,
    pub measuring: bool,
    /// Marks over the open photo: what they are for and the picture.
    pub marks: Option<((u64, u64, Marked), Option<egui::TextureHandle>)>,
    pub marking: bool,
    pub demo_compare: Option<usize>,
    pub compare_soon: Option<Arc<Item>>,
    pub new_marks: Option<((u64, u64, Marked), Option<crate::mac::Pixels>)>,
    /// Details have already been looked up for this content of the folder.
    indexed: bool,
    /// The same for cameras, lenses and places.
    indexed_more: bool,
    pub ratings: Ratings,
    pub stars: Stars,
    /// The last rating could not be saved to disk.
    pub unsaved: bool,
    seed: u64,

    /// Photos after filtering and sorting.
    pub view: Vec<Arc<Item>>,
    pub shown_folders: Vec<Folder>,
    pub search: String,
    pub filter: Filter,
    /// Selected position: folders first, then photos.
    pub selected: Option<usize>,
    /// Several selected photos; empty when only the one at `selected` is.
    pub picked: HashSet<u64>,
    /// Where a range selected with ⇧ starts.
    pub anchor: Option<usize>,
    /// JPGs hidden behind the RAW from the same shutter press; the key is the id of the RAW.
    pub pairs: HashMap<u64, Arc<Item>>,
    /// How many photos of the folder are rejected.
    pub rejected: usize,
    pub steps: Vec<Step>,
    /// This photo should be shown as soon as it is in the list.
    pub find: Option<PathBuf>,
    /// What was selected in folders when they were left, and what of it should be selected now.
    places: HashMap<PathBuf, PathBuf>,
    back_to: Option<PathBuf>,
    /// When the thumbnails moved last and where they were; the date shows up meanwhile.
    pub moved: (f32, Option<std::time::Instant>),
    /// Rejected photos waiting for confirmation that they go to the Trash.
    pub clearing: Option<Vec<Arc<Item>>>,
    pub help: bool,
    /// Connected memory cards.
    pub cards: Vec<PathBuf>,
    pub map: Option<crate::map::View>,
    pub form: Option<import::Form>,
    pub export_ask: Option<export::Ask>,
    pub exporting: Option<export::Run>,
    pub job: Option<import::Job>,
    pub imported: Option<Result<import::Report, String>>,
    /// The press of the mouse button has already changed the selection.
    pub pressed: bool,
    pub focus_search: bool,
    /// Scroll the list so that the selection is visible.
    pub reveal: bool,
    /// When scrolling, put the selection in the middle, not at the edge.
    pub center: bool,
    /// Was the selection fully visible in the last frame?
    pub selected_visible: bool,
    /// Layout of the last frame: number of columns and height.
    pub layout: (usize, i32),
    pub reset_scroll: bool,
    pub menu_at: Option<usize>,
    pub columns: usize,
    pub page: usize,

    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    warmed: Arc<Mutex<bool>>,
    pub fullscreen: Option<bool>,
    pub shot: Option<crate::shot::Shot>,
    /// A checking run does not change the person's settings.
    pub keep_settings: bool,
    pub probe: Option<crate::shot::Probe>,
    /// Trial opening of a photo from the command line: position, strip, zoom.
    pub demo: Option<(usize, bool, Option<f32>)>,
    /// Made-up stars for the sample pictures; they are not saved anywhere.
    pub demo_stars: bool,
    /// Check screenshot with a selection and marks.
    pub demo_pick: bool,
    /// Opens this window right after the folder is read.
    pub demo_window: Option<String>,
    /// Results of background work: renaming, Trash, saving a copy.
    pub outcomes: (Sender<Outcome>, Receiver<Outcome>),
    pub renaming: Option<Rename>,
    /// Photos on a disk without Trash waiting for confirmation; `true` if the disk has its own bin.
    pub doomed: Option<(Vec<Arc<Item>>, bool)>,
    /// No need to ask about deleting without Trash any more.
    pub erase_freely: bool,
    /// Copied edits.
    pub copied: Option<crate::edit::Look>,
    pub said: Option<(String, std::time::Instant)>,
    /// Apps that can open the given photo.
    pub openers: (u64, Vec<PathBuf>),
    /// Check screenshot of editing: which part of it to show.
    pub demo_edit: Option<String>,
    /// Check screenshot with an open menu.
    pub demo_menu: bool,
    /// Photo opened from Finder that waits until its folder is read.
    wanted: Option<String>,
    pub offer: Arc<Mutex<Offer>>,
    /// Check screenshot in real full screen.
    pub try_full: bool,
}

impl App {
    pub fn new(ctx: &egui::Context, set: Settings, start: PathBuf, shot: Option<crate::shot::Shot>) -> Self {
        let c = ctx.clone();
        let scanner = Scanner::new(move || c.request_repaint());
        let (tx, stored_meta) = channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(disk::load_meta());
            c.request_repaint();
        });
        let outcomes = channel();
        let mut tree = Tree::new();
        tree.set_pins(set.pins.clone());
        let mut app = Self {
            saved: set.text(),
            set,
            scanner,
            thumbs: Thumbs::new(ctx),
            loader: Loader::new(ctx),
            tree,
            viewer: None,
            folder: PathBuf::new(),
            ticket: 0,
            deep: false,
            grown: false,
            listed: (std::time::Instant::now(), std::time::Duration::ZERO),
            scanning: false,
            unreadable: false,
            folders: Vec::new(),
            items: Vec::new(),
            meta: HashMap::new(),
            stored_meta: Some(stored_meta),
            indexer: None,
            star_reader: None,
            new_words: false,
            texts: HashMap::new(),
            words_here: Vec::new(),
            wording: None,
            new_stars: false,
            saver: Saver::new(outcomes.0.clone(), ctx),
            prints: HashMap::new(),
            groups: HashMap::new(),
            seen: HashMap::new(),
            shut: HashSet::new(),
            watcher: None,
            watched: false,
            printer: None,
            printed: false,
            regroup: false,
            grouping: false,
            compare: None,
            measure: Vec::new(),
            measuring: false,
            marks: None,
            marking: false,
            demo_compare: None,
            compare_soon: None,
            new_marks: None,
            indexed: false,
            indexed_more: false,
            ratings: Ratings::load(shot.is_none()),
            stars: Stars::Any,
            unsaved: false,
            seed: 1,
            view: Vec::new(),
            shown_folders: Vec::new(),
            search: String::new(),
            contents: Default::default(),
            hazy: Default::default(),
            people: None,
            who: None,
            room: Default::default(),
            deep_search: false,
            filter: Filter::All,
            selected: None,
            picked: HashSet::new(),
            anchor: None,
            pairs: HashMap::new(),
            rejected: 0,
            steps: Vec::new(),
            find: None,
            places: HashMap::new(),
            back_to: None,
            moved: (0.0, None),
            clearing: None,
            help: false,
            cards: Vec::new(),
            map: None,
            form: None,
            export_ask: None,
            exporting: None,
            job: None,
            imported: None,
            pressed: false,
            focus_search: false,
            reveal: false,
            center: false,
            selected_visible: false,
            layout: (0, 0),
            reset_scroll: false,
            menu_at: None,
            columns: 1,
            page: 1,
            back: Vec::new(),
            forward: Vec::new(),
            warmed: Arc::default(),
            fullscreen: None,
            keep_settings: shot.is_some(),
            probe: None,
            demo: None,
            demo_stars: false,
            demo_pick: false,
            demo_window: None,
            outcomes,
            renaming: None,
            doomed: None,
            erase_freely: false,
            copied: None,
            said: None,
            openers: (0, Vec::new()),
            demo_edit: None,
            demo_menu: false,
            wanted: None,
            offer: Arc::new(Mutex::new(Offer::Hidden)),
            try_full: false,
            shot,
        };
        app.load(start);
        app
    }

    // ------------------------------------------------------------ folders

    pub fn open_folder(&mut self, path: PathBuf) {
        if path != self.folder {
            self.back.push(self.folder.clone());
            self.forward.clear();
        }
        self.load(path);
    }

    fn load(&mut self, path: PathBuf) {
        if std::mem::take(&mut self.deep_search) {
            self.deep = false;
        }
        self.look_again();
        if path != self.folder {
            self.steps.clear();
            self.find = None;
            let at = self.selected.and_then(|s| self.shown_folders.get(s).map(|f| f.path.clone()).or_else(|| Some(self.photo(s)?.path.clone())));
            if let Some(at) = at {
                self.places.insert(self.folder.clone(), at);
            }
            // On the way up the folder one comes from is selected.
            let from = self.folder.strip_prefix(&path).ok().and_then(|p| p.components().next()).map(|c| path.join(c));
            self.back_to = from.or_else(|| self.places.get(&path).cloned()).filter(|_| self.wanted.is_none());
            self.moved = (f32::NAN, None);
        }
        (self.anchor, self.rejected) = (None, 0);
        self.picked.clear();
        self.pairs.clear();
        self.folder = path;
        self.search.clear();
        self.folders.clear();
        self.items.clear();
        self.view.clear();
        self.shown_folders.clear();
        self.selected = None;
        self.reset_scroll = true;
        self.indexer = None;
        self.star_reader = None;
        self.printer = None;
        self.prints.clear();
        self.groups.clear();
        self.forget_eyes();
        self.seen.clear();
        self.set.folder = Some(self.folder.clone());
        self.tree.reveal(&self.folder, &self.scanner);
        self.rescan();
    }

    /// Selects what was selected when this folder was left.
    fn return_to(&mut self) -> bool {
        let Some(p) = &self.back_to else { return false };
        let folder = self.shown_folders.iter().position(|f| f.path == *p);
        let photo = || self.view.iter().position(|i| i.path == *p).map(|i| i + self.shown_folders.len());
        let Some(at) = folder.or_else(photo) else { return false };
        self.choose(Some(at), false, false);
        (self.reset_scroll, self.reveal, self.center) = (false, true, true);
        true
    }

    /// Every photo of the folder again, whatever was hiding some.
    pub fn show_all(&mut self) {
        (self.filter, self.stars) = (Filter::All, Stars::Any);
        self.search.clear();
        self.reveal = true;
        self.refresh();
    }

    /// Other photos are shown than those that were looked at.
    pub fn look_again(&mut self) {
        self.contents.again();
        self.hazy.again();
        if let Some(p) = &mut self.people {
            p.again();
        }
    }

    pub fn rescan(&mut self) {
        (self.scanning, self.grown) = (true, false);
        self.ticket = self.scanner.open(&self.folder, self.deep);
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
    pub fn go_back(&mut self) {
        if let Some(p) = self.back.pop() {
            self.forward.push(self.folder.clone());
            self.load(p);
        }
    }
    pub fn go_forward(&mut self) {
        if let Some(p) = self.forward.pop() {
            self.back.push(self.folder.clone());
            self.load(p);
        }
    }
    pub fn go_up(&mut self) {
        if let Some(p) = self.folder.parent() {
            self.open_folder(p.to_owned());
        }
    }

    /// Shows what has come from nested folders so far.
    fn show_grown(&mut self) {
        self.grown = false;
        let start = std::time::Instant::now();
        self.refresh();
        self.show_wanted(false);
        let found = self.find.clone();
        if self.jump_to(found.as_deref()) {
            self.find = None;
        }
        if self.selected.is_some() || self.viewer.is_some() || self.return_to() {
            self.back_to = None;
        }
        self.listed = (std::time::Instant::now(), start.elapsed());
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.scanner.inbox.try_recv() {
            match m {
                Msg::Volumes(v) => {
                    // A card in the reader of the one running tests must not decide how they end.
                    if !cfg!(test) {
                        let all = v.clone();
                        self.in_background(ctx, move || Outcome::Cards(crate::import::cards(&all)));
                    }
                    self.tree.set_volumes(v);
                }
                Msg::Children { path, folders } => self.tree.set_children(path, folders),
                Msg::Folder { ticket, listing, ok, done, append } => {
                    if ticket != self.ticket {
                        continue;
                    }
                    if append && !done {
                        // Nested folders come faster than a long list can be made again and again.
                        self.items.extend(listing.items);
                        self.grown = true;
                        continue;
                    }
                    (self.scanning, self.grown) = (!done, false);
                    (self.indexed, self.indexed_more, self.printed) = (false, false, false);
                    self.look_again();
                    if ok && done {
                        self.thumbs.forgive();
                        self.loader.forgive();
                    }
                    if append {
                        self.items.extend(listing.items);
                    } else {
                        self.unreadable = !ok;
                        self.folders = listing.folders;
                        self.items = listing.items;
                    }
                    if self.demo_stars {
                        for (n, i) in self.items.iter().enumerate() {
                            self.ratings.set(i, [5, 0, 3, 4, 0, 2, 1][n % 7]);
                            self.ratings.set_mark(Mark::Label, i, [3, 0, 2, 0, 1, 4, 5, 0][n % 8]);
                        }
                    }
                    self.refresh();
                    self.show_wanted(done);
                    let found = self.find.clone();
                    if self.jump_to(found.as_deref()) || done {
                        self.find = None;
                    }
                    // Unless something else has been selected meanwhile.
                    if self.selected.is_some() || self.viewer.is_some() || self.return_to() || done {
                        self.back_to = None;
                    }
                    if self.demo_pick {
                        use Flag::{Kept, None as Not, Rejected};
                        for (n, i) in self.view.iter().enumerate() {
                            self.ratings.set_flag(&i.path, [Kept, Not, Rejected, Kept, Not, Not, Kept][n % 7]);
                        }
                        self.recount();
                        let base = self.shown_folders.len();
                        self.choose(Some(base + 4), false, false);
                        self.choose(Some(base + 6), false, true);
                    }
                    if done && let Some(w) = self.demo_window.take() {
                        let some: Vec<_> = self.view.iter().take(4).cloned().collect();
                        match w.as_str() {
                            "words" => self.ask_words(some),
                            "map" => self.toggle_map(),
                            "ideas" => some.into_iter().take(1).for_each(|i| self.demo_ideas(ctx, i)),
                            "people" | "names" => {
                                self.set.people = true;
                                self.toggle_people();
                                if let Some(p) = &mut self.people {
                                    p.demo = w == "names";
                                }
                            }
                            _ => self.ask_export(some, None),
                        }
                    }
                    if done {
                        self.star_reader = Some(index(self.items.clone(), ctx.clone(), read_stars));
                        self.warm_up();
                        if let Some((i, strip, zoom)) = self.demo.take() {
                            self.open_photo(i);
                            if let Some(v) = &mut self.viewer {
                                v.strip_pinned = strip;
                                v.info = strip;
                                v.zoom = zoom;
                                match self.demo_edit.as_deref() {
                                    Some("focus") => v.mark = Some(Marked::Focus),
                                    Some("lost") => v.mark = Some(Marked::Lost),
                                    Some(_) => v.start_edit(crate::actions::First::None),
                                    None => {}
                                }
                            }
                        }
                    }
                }
            }
        }
        if self.grown {
            // Most of the time stays for the window, however many photos there are.
            let pause = (self.listed.1 * 10).max(std::time::Duration::from_millis(400));
            match pause.checked_sub(self.listed.0.elapsed()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.show_grown(),
            }
        }
        if let Some(m) = self.stored_meta.as_ref().and_then(|r| r.try_recv().ok()) {
            self.meta.extend(m);
            self.stored_meta = None;
            if self.sorted_by_meta() {
                self.refresh();
            }
        }
        let metas = std::mem::take(&mut self.thumbs.metas);
        self.learn(metas);
        let more = self.needs_more();
        let ready = (!self.indexed || (more && !self.indexed_more)) && !self.scanning && self.stored_meta.is_none();
        if self.needs_meta() && self.indexer.is_none() && ready {
            self.indexed = true;
            self.indexed_more |= more;
            let missing: Vec<_> =
                self.items.iter().filter(|i| self.meta.get(&i.id).is_none_or(|m| more && m.more.is_none())).cloned().collect();
            if !missing.is_empty() {
                self.indexer = Some(index(missing, ctx.clone(), read_meta));
            }
        }
        if let Some(ix) = &self.indexer {
            let (got, ended) = ix.take();
            self.learn(got);
            if ended {
                self.indexer = None;
                self.regroup = true;
            }
            // The order does not change under one's hands while reading, it is sorted once at the end.
            if ended && (self.sorted_by_meta() || self.filter == Filter::Best || (self.needs_more() && self.viewer.is_none())) {
                self.refresh();
            }
        }
        if let Some(r) = &self.star_reader {
            let (got, ended) = r.take();
            for (i, s) in got {
                self.new_stars |= s.stars.is_some_and(|s| self.ratings.learn(Mark::Stars, &i, s));
                self.new_stars |= s.label.is_some_and(|l| self.ratings.learn(Mark::Label, &i, l));
                self.new_words |= crate::words::searchable(&s).is_some_and(|t| self.texts.get(&i.id) != Some(&t));
                self.learn_words(i.id, &s);
            }
            if ended {
                self.star_reader = None;
            }
            // The list does not change under an open photo, it is filtered again after closing.
            if ended && self.viewer.is_none() {
                let marks = std::mem::take(&mut self.new_stars) && (self.by_stars() || self.by_flags());
                let words = std::mem::take(&mut self.new_words) && !self.search.is_empty();
                if marks || words || matches!(self.filter, Filter::Edited | Filter::Untouched) {
                    self.refresh();
                }
            }
        }
        self.find_similar(ctx);
        self.find_closed(ctx);
        self.read_contents(ctx);
        self.read_hazy(ctx);
        self.find_people(ctx);
        self.thumbs.poll(ctx);
        self.loader.poll(ctx);
    }

    /// Groups of similar shots; nothing is read or computed until the person asks for them.
    fn find_similar(&mut self, ctx: &egui::Context) {
        if !self.groups_wanted() {
            return;
        }
        if !self.printed && !self.scanning && self.printer.is_none() {
            self.printed = true;
            self.regroup = true;
            let missing: Vec<_> = self.items.iter().filter(|i| i.kind != Kind::Video && !self.prints.contains_key(&i.id)).cloned().collect();
            if !missing.is_empty() {
                self.printer = Some(index(missing, ctx.clone(), read_print));
            }
        }
        if let Some(ix) = &self.printer {
            let (got, ended) = ix.take();
            self.prints.extend(got);
            if ended {
                self.printer = None;
                self.regroup = true;
            }
        }
        let ready = self.printer.is_none() && self.indexer.is_none() && (self.indexed || self.stored_meta.is_none());
        if self.regroup && ready && !self.scanning && !self.grouping {
            (self.regroup, self.grouping) = (false, true);
            let hidden: HashSet<u64> = pick::pairs(&self.items).values().filter(|_| self.set.pair).map(|i| i.id).collect();
            let shots: Vec<_> = self
                .items
                .iter()
                .filter(|i| !hidden.contains(&i.id))
                .filter_map(|i| {
                    let taken = self.meta.get(&i.id).and_then(|m| m.taken.clone());
                    Some(similar::Shot { item: i.clone(), taken, print: self.prints.get(&i.id)?.clone() })
                })
                .collect();
            let folder = hash(&[self.folder.as_os_str().as_encoded_bytes()]);
            self.in_background(ctx, move || Outcome::Grouped(folder, similar::groups(shots)));
        }
    }

    pub fn grouped(&mut self, folder: u64, groups: HashMap<u64, Place>) {
        self.grouping = false;
        if folder != hash(&[self.folder.as_os_str().as_encoded_bytes()]) {
            self.regroup = true;
            return;
        }
        let changed = self.groups != groups;
        self.watched &= !changed;
        self.groups = groups;
        if changed && self.filter == Filter::Similar && self.viewer.is_none() && self.compare.is_none() {
            self.refresh();
        }
        if let Some(i) = self.demo_compare.take().and_then(|n| self.view.get(n).cloned()) {
            self.compare_soon = Some(i);
        }
    }

    /// Closed eyes in groups of similar shots; nothing is done until the person turns it on.
    fn find_closed(&mut self, ctx: &egui::Context) {
        if !self.set.eyes || !self.set.similar {
            return;
        }
        if let Some(ix) = &self.watcher {
            let (got, ended) = ix.take();
            self.seen.extend(got);
            if ended {
                self.watcher = None;
                let mut by: HashMap<u32, Vec<(u64, &similar::Seen)>> = HashMap::new();
                for (id, p) in &self.groups {
                    if let Some(s) = self.seen.get(id) {
                        by.entry(p.group).or_default().push((*id, s));
                    }
                }
                self.shut = by.values().flat_map(|g| similar::closed(g)).collect();
            }
        }
        if !self.watched && self.watcher.is_none() && !self.groups.is_empty() && !self.comparing_shots() && self.viewer.is_none() {
            self.watched = true;
            // The whole photo would have to come over the network, that is not worth it.
            let some: Vec<_> = self.items.iter().filter(|i| !i.remote && self.groups.contains_key(&i.id) && !self.seen.contains_key(&i.id)).cloned().collect();
            self.watcher = Some(index(some, ctx.clone(), read_eyes));
        }
    }

    fn forget_eyes(&mut self) {
        (self.watcher, self.watched) = (None, false);
        self.shut.clear();
    }

    /// Closed eyes are still being looked for; only the check screenshot waits for it.
    fn watching(&self) -> bool {
        self.watcher.is_some() || (self.set.eyes && !self.watched && !self.groups.is_empty() && self.viewer.is_none())
    }

    pub fn show_eyes(&mut self, on: bool) {
        self.set.eyes = on;
        self.forget_eyes();
        if on && !self.set.similar {
            self.show_similar(true);
        }
    }

    /// A search below the folder goes through too many photos to look at each one of them.
    fn groups_wanted(&self) -> bool {
        self.set.similar && (!self.deep_search || self.filter == Filter::Similar)
    }

    pub fn comparing_shots(&self) -> bool {
        self.groups_wanted() && (self.printer.is_some() || self.grouping || (self.regroup && !self.scanning))
    }

    pub fn show_similar(&mut self, on: bool) {
        self.set.similar = on;
        (self.printed, self.regroup) = (false, on);
        if !on {
            self.groups.clear();
            self.printer = None;
            self.forget_eyes();
        }
    }

    /// Asks for the marks over the photo; until they are computed, the photo stays clean.
    pub fn marks_for(&mut self, ctx: &egui::Context, item: &Arc<Item>, what: Marked) -> Option<egui::TextureId> {
        let key = (item.id, settings::age() ^ item.stamp(), what);
        if let Some((k, tex)) = &self.marks
            && *k == key
        {
            return tex.as_ref().map(|t| t.id());
        }
        if !self.marking {
            self.marking = true;
            let i = item.clone();
            self.in_background(ctx, move || {
                let made = std::panic::catch_unwind(|| crate::compare::mark_picture(&i, what));
                Outcome::Marked(key, made.ok().flatten())
            });
        }
        None
    }

    pub fn marked_done(&mut self, key: (u64, u64, Marked), px: Option<crate::mac::Pixels>) {
        self.marking = false;
        self.new_marks = Some((key, px));
    }

    /// Remembers new details on disk too.
    fn learn(&mut self, mut new: Vec<(u64, Meta)>) {
        for (id, m) in &mut new {
            // Thumbnails bring only a part, what is already known stays.
            m.more = m.more.take().or_else(|| self.meta.get(id)?.more.clone());
        }
        new.retain(|(id, m)| self.meta.get(id) != Some(m));
        if !new.is_empty() && self.stored_meta.is_none() {
            disk::save_meta(&new);
        }
        self.meta.extend(new);
    }

    fn sorted_by_meta(&self) -> bool {
        matches!(self.set.sort, Sort::Taken | Sort::Pixels)
    }

    fn needs_meta(&self) -> bool {
        !self.set.grid || self.sorted_by_meta() || self.set.similar || self.filter == Filter::Best || self.needs_more()
    }

    /// Camera, lens and place are read only when someone searches by them.
    fn needs_more(&self) -> bool {
        !self.search.trim().is_empty() || self.map.is_some()
    }

    // ------------------------------------------------------------ stars

    fn by_flags(&self) -> bool {
        matches!(self.filter, Filter::Kept | Filter::Rejected | Filter::Undecided | Filter::Label(_))
    }

    fn by_stars(&self) -> bool {
        self.stars != Stars::Any || self.set.sort == Sort::Rating
    }

    pub fn indexing(&self) -> bool {
        self.indexer.is_some()
    }

    /// The first RAW development after start takes the system seconds; we do it before it is needed.
    fn warm_up(&self) {
        let Some(raw) = self.items.iter().find(|i| i.kind == Kind::Raw && !i.remote).cloned() else { return };
        let Ok(mut done) = self.warmed.lock() else { return };
        if !std::mem::replace(&mut *done, true) {
            std::thread::spawn(move || decode::system(&raw, 1024, None, &|| true));
        }
    }

    // ------------------------------------------------------------ order

    pub fn photo(&self, index: usize) -> Option<&Arc<Item>> {
        self.view.get(index.checked_sub(self.shown_folders.len())?)
    }

    /// The best photos of what is open; rejected ones never belong to them.
    fn best(&self, behind: &HashSet<u64>) -> HashSet<u64> {
        let when = |i: &Item| self.meta.get(&i.id).and_then(|m| similar::seconds(m.taken.as_deref()?)).unwrap_or(i.modified);
        let rated = |i: &Arc<Item>| Some((i.id, when(i), self.contents.score(i.id)?));
        let all = self.items.iter().filter(|i| !behind.contains(&i.id) && self.ratings.flag(&i.path) != Flag::Rejected);
        crate::content::best(all.filter_map(rated).collect())
    }

    /// Recomputes the shown list and keeps the selection.
    pub fn refresh(&mut self) {
        let keep = self.selected.and_then(|s| self.photo(s)).map(|i| i.id);
        let keep_folder =
            self.selected.and_then(|s| self.shown_folders.get(s)).map(|f| f.path.clone());
        let viewed = self.viewer.as_ref().and_then(|v| self.view.get(v.index)).map(|i| i.id);

        let words = crate::content::asked(&self.search, self.set.content);
        let hit = |s: &str| words.iter().all(|w| s.contains(&w.word));
        // A pair is one photo, except when only one kind of file should be shown.
        let pair = self.set.pair && !matches!(self.filter, Filter::Raw | Filter::Other);
        self.pairs = if pair { pick::pairs(&self.items) } else { HashMap::new() };
        let behind: HashSet<u64> = self.pairs.values().map(|i| i.id).collect();
        self.recount();
        self.shown_folders = match self.filter {
            // Folders would only be in the way when choosing by stars.
            Filter::All if self.stars == Stars::Any => self.folders.iter().filter(|f| hit(&f.fold)).cloned().collect(),
            _ => Vec::new(),
        };
        if !words.is_empty() && self.who.is_none() {
            self.who = Some(crate::people::who());
        }
        let nobody = HashMap::new();
        let places = crate::words::places(&words, &self.items, &self.folder);
        let best = if self.filter == Filter::Best { self.best(&behind) } else { HashSet::new() };
        self.view = self
            .items
            .iter()
            .filter(|i| match self.filter {
                Filter::All => true,
                Filter::Raw => i.kind == Kind::Raw,
                Filter::Other => i.kind != Kind::Raw,
                Filter::Kept => self.ratings.flag(&i.path) == Flag::Kept,
                Filter::Rejected => self.ratings.flag(&i.path) == Flag::Rejected,
                Filter::Undecided => self.ratings.flag(&i.path) == Flag::None,
                Filter::Edited => edited(i),
                Filter::Untouched => i.kind != Kind::Video && !edited(i),
                Filter::Label(n) => self.label_of(i) == n,
                Filter::Video => i.kind == Kind::Video,
                Filter::Similar => self.groups.contains_key(&i.id),
                Filter::Best => best.contains(&i.id),
                Filter::Hazy => self.hazy.holds(i.id),
            })
            .filter(|i| self.people.as_ref().is_none_or(|p| p.holds(i)))
            .filter(|i| self.map.as_ref().is_none_or(|m| m.holds(i, &self.meta)))
            .filter(|i| !behind.contains(&i.id) && crate::words::hit(&words, i, &self.texts, &self.meta, &self.contents.all, &places, self.who.as_ref().unwrap_or(&nobody)) && self.stars.hit(self.stars_of(i)))
            .cloned()
            .collect();
        order(&mut self.view, self.set.sort, self.set.desc, &self.meta, &self.ratings, self.seed);
        if self.filter == Filter::Similar {
            // Shots of one group belong next to each other whatever the order.
            self.view.sort_by_key(|i| self.groups.get(&i.id).map(|p| (p.group, p.at)));
        }

        self.trim_picked();
        self.anchor = None;
        let base = self.shown_folders.len();
        self.selected = keep
            .and_then(|id| self.view.iter().position(|i| i.id == id))
            .map(|i| i + base)
            .or_else(|| {
                let p = keep_folder?;
                self.shown_folders.iter().position(|f| f.path == p)
            });
        if let Some(v) = &mut self.viewer {
            match viewed.and_then(|id| self.view.iter().position(|i| i.id == id)) {
                Some(i) => v.index = i,
                // The open photo disappeared from the disk: we stay on the nearest one.
                None if self.view.is_empty() => self.close_viewer(),
                None => v.index = v.index.min(self.view.len() - 1),
            }
        }
        self.thumbs.prepare(self.view.clone());
    }

    pub fn set_language(&mut self, l: Lang) {
        lang::set(l);
        self.set.lang = l;
        self.tree.retitle();
    }

    pub fn set_sort(&mut self, sort: Sort, desc: bool) {
        if sort == Sort::Random {
            self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| d.subsec_nanos() as u64 | 1),
            );
        }
        self.set.sort = sort;
        self.set.desc = desc;
        self.reveal = true;
        self.refresh();
    }

    pub fn status(&self) -> String {
        let mut s = lang::count(self.view.len(), "photo|photos");
        // A pair counts as one photo.
        let all = self.items.len() - self.pairs.len();
        if self.view.len() != all {
            s += " ";
            s += &trf("of {}", &[&all]);
        }
        if !self.shown_folders.is_empty() {
            s += ", ";
            s += &lang::count(self.shown_folders.len(), "folder|folders");
        }
        let total: u64 = self.view.iter().map(|i| i.size).sum();
        if total > 0 {
            s += &format!("  ·  {}", kit::bytes(total));
        }
        s
    }

    // ------------------------------------------------------------ opening

    pub fn activate(&mut self, index: usize) {
        if let Some(f) = self.shown_folders.get(index) {
            self.open_folder(f.path.clone());
        } else {
            self.open_photo(index - self.shown_folders.len());
        }
    }

    pub fn open_photo(&mut self, index: usize) {
        if index < self.view.len() {
            self.viewer = Some(Viewer::new(index));
            self.fullscreen = Some(true);
        }
    }

    pub fn close_viewer(&mut self) {
        if let Some(v) = self.viewer.take() {
            let at = (!self.view.is_empty()).then(|| v.index + self.shown_folders.len());
            self.choose(at, false, false);
            self.reveal = true;
            self.center = true;
            self.loader.rest();
            self.fullscreen = Some(false);
            if self.by_stars() || self.by_flags() {
                let old = self.view.clone();
                self.refresh();
                // The photo no longer matches the filter: the nearest remaining one gets selected.
                if self.selected.is_none() {
                    let at = v.index.min(old.len());
                    let near = old[at..].iter().chain(old[..at].iter().rev());
                    let place: HashMap<u64, usize> =
                        self.view.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
                    self.selected = near
                        .filter_map(|p| place.get(&p.id))
                        .next()
                        .map(|i| i + self.shown_folders.len());
                }
            }
        }
    }

    pub fn save_settings(&mut self) {
        let t = self.set.text();
        if t != self.saved && !self.keep_settings {
            if let Some(f) = settings_file() {
                let _ = std::fs::write(f, &t);
            }
            self.saved = t;
        }
    }
}

pub fn order(
    v: &mut [Arc<Item>],
    sort: Sort,
    desc: bool,
    meta: &HashMap<u64, Meta>,
    ratings: &Ratings,
    seed: u64,
) {
    let name = |a: &Arc<Item>, b: &Arc<Item>| {
        natural(&a.fold, &b.fold).then_with(|| a.path.cmp(&b.path))
    };
    // Photos without the detail always go last, in reverse order too.
    fn known<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) if desc => b.cmp(&a),
            (Some(a), Some(b)) => a.cmp(&b),
            (a, b) => b.is_some().cmp(&a.is_some()),
        }
    }
    let time = |t: i64| (t != 0).then_some(t);
    match sort {
        Sort::Random => v.sort_by_cached_key(|i| hash(&[&i.id.to_le_bytes(), &seed.to_le_bytes()])),
        _ => v.sort_by(|a, b| {
            let first = match sort {
                Sort::Name | Sort::Random => return if desc { name(b, a) } else { name(a, b) },
                Sort::Taken => {
                    let t = |i: &Arc<Item>| meta.get(&i.id).and_then(|m| m.taken.as_deref());
                    known(t(a), t(b), desc)
                }
                Sort::Pixels => {
                    let t = |i: &Arc<Item>| {
                        let [w, h] = meta.get(&i.id)?.size;
                        (w > 0).then_some(w as u64 * h as u64)
                    };
                    known(t(a), t(b), desc)
                }
                Sort::Rating => {
                    let t = |i: &Arc<Item>| Some(ratings.get(i)).filter(|s| *s > 0);
                    known(t(a), t(b), desc)
                }
                Sort::Modified => known(time(a.modified), time(b.modified), desc),
                Sort::Created => known(time(a.created), time(b.created), desc),
                Sort::Added => known(time(a.added), time(b.added), desc),
                Sort::Size => known(Some(a.size), Some(b.size), desc),
                Sort::Type => known(Some(&a.ext), Some(&b.ext), desc),
            };
            first.then_with(|| name(a, b))
        }),
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let began = std::time::Instant::now();
        self.poll(&ctx);
        self.poll_actions();
        if let Some(on) = self.fullscreen.take()
            && (self.shot.is_none() || self.try_full)
            && let Some(w) = frame.winit_window()
        {
            use winit::platform::macos::WindowExtMacOS;
            // Instant full screen, without the system's one-second animation.
            w.set_simple_fullscreen(on);
            ctx.request_repaint();
        }
        let screen = frame
            .winit_window()
            .and_then(|w| w.current_monitor())
            .map_or(3000, |m| m.size().width.max(m.size().height));

        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()));
        if let Some(p) = dropped {
            self.open_path(p);
        }
        if let Some(p) = crate::finder::take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.open_path(p);
        }
        if let Some(i) = self.compare_soon.take() {
            self.start_compare(&ctx, &i);
        }
        if let Some(m) = self.map.as_mut().filter(|_| self.compare.is_some() || self.viewer.is_some()) {
            m.hide();
        }
        if self.compare.is_some() {
            self.show_compare(ui, screen.clamp(1024, 8000));
        } else if self.viewer.is_some() {
            self.show_viewer(ui, screen.clamp(1024, 8000));
        } else {
            self.show_browser(ui);
        }
        self.overlays(&ctx);
        // Checks and measurements must not depend on the internet.
        if self.set.updates && self.shot.is_none() && self.probe.is_none() && !cfg!(test)
            && let Some(t) = crate::news::look(self.set.checked, &ctx)
        {
            self.set.checked = t;
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.scanner.in_use();
        }
        self.save_settings();
        if let Some(p) = &mut self.probe {
            use crate::shot::Act;
            let loaded = !self.scanning && self.indexer.is_none() && !self.view.is_empty();
            match p.tick(&ctx, loaded, self.selected_visible, began) {
                Act::Nothing => {}
                Act::Open => self.open_photo(self.selected.unwrap_or(0) % self.view.len()),
                Act::Close => self.close_viewer(),
                Act::Next => {
                    if let Some(v) = &mut self.viewer {
                        v.step(p.stride, self.view.len());
                    }
                }
            }
        }
        // Marks are drawn only over a sharp photo.
        let marked = self.viewer.as_ref().is_none_or(|v| {
            let sharp = || self.view.get(v.index).and_then(|i| self.loader.slot(i.id)).is_some_and(|s| s.sharp);
            v.mark.is_none() || self.marks.is_some() && sharp()
        });
        let ready = marked && self.viewer.as_ref().is_none_or(Viewer::drawn) && !self.comparing_shots() && !self.watching() && !self.finding_people() && !self.suggesting() && !(self.set.content && self.contents.busy()) && !(self.filter == Filter::Hazy && self.hazy.busy()) && self.demo_compare.is_none() && !self.measuring;
        if let Some(s) = &mut self.shot {
            s.tick(&ctx, ready);
        }
    }

    /// The app does not close until the edits are on disk.
    fn on_exit(&mut self) {
        if let Some(j) = self.job.take() {
            j.end();
        }
        if self.people.take().is_some() {
            crate::people::clean_up();
        }
        self.saver.finish();
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.05, 0.05, 0.05, 1.0]
    }
}

impl App {
    /// Opens a folder; shows a photo in full screen with its folder around it.
    pub fn open_path(&mut self, p: PathBuf) {
        self.compare = None;
        self.wanted = None;
        if p.is_dir() {
            if self.viewer.is_some() {
                self.close_viewer();
            }
            self.open_folder(p);
            return;
        }
        let (Some(d), Some(name)) = (p.parent(), p.file_name()) else { return };
        // Full screen is not turned off between two photos, so that it does not flash.
        let full = self.viewer.take().is_some();
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        if ext.is_some_and(|e| decode::kind_of(&e).is_some()) {
            self.wanted = Some(crate::scan::display_name(&name.to_string_lossy()));
        }
        // Active filters could hide the photo.
        (self.stars, self.filter) = (Stars::Any, Filter::All);
        if d == self.folder && !self.deep {
            self.search.clear();
            self.refresh();
            self.show_wanted(false);
            if self.viewer.is_some() {
                return;
            }
        }
        self.deep = false;
        self.open_folder(d.to_owned());
        if full && self.wanted.is_none() {
            self.fullscreen = Some(false);
        }
    }

    fn show_wanted(&mut self, done: bool) {
        let Some(name) = &self.wanted else { return };
        let here = |i: &Arc<Item>| i.name == *name || self.pairs.get(&i.id).is_some_and(|j| j.name == *name);
        if let Some(i) = self.view.iter().position(here) {
            self.wanted = None;
            self.selected = Some(i + self.shown_folders.len());
            self.open_photo(i);
        } else if done {
            self.wanted = None;
            self.fullscreen = Some(false);
        }
    }

    /// Finds out in the background whether to offer opening photos from Finder.
    pub fn check_offer(&self, ctx: &egui::Context) {
        if self.set.asked || self.keep_settings || !crate::finder::bundled() {
            return;
        }
        self.offer_work(ctx, || {
            if crate::finder::elsewhere() > 0 { Offer::Ask } else { Offer::Hidden }
        });
    }

    pub fn accept_offer(&mut self, ctx: &egui::Context) {
        self.set.asked = true;
        self.set_offer(Offer::Working);
        self.offer_work(ctx, || Offer::Done(crate::finder::become_default()));
    }

    pub fn set_offer(&self, o: Offer) {
        if let Ok(mut x) = self.offer.lock() {
            *x = o;
        }
    }

    fn offer_work(&self, ctx: &egui::Context, work: fn() -> Offer) {
        let (offer, ctx) = (self.offer.clone(), ctx.clone());
        std::thread::spawn(move || {
            let o = work();
            if let Ok(mut x) = offer.lock() {
                *x = o;
            }
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::make_item;

    fn items() -> Vec<Arc<Item>> {
        [("b10.jpg", 5, 30), ("b2.arw", 9, 10), ("a1.png", 7, 0)]
            .into_iter()
            .map(|(n, size, m)| {
                Arc::new(make_item(Path::new("/x").join(n), size, m, m, m, false).unwrap())
            })
            .collect()
    }

    fn sorted(s: Sort, desc: bool, meta: &HashMap<u64, Meta>) -> Vec<String> {
        let mut v = items();
        let mut stars = Ratings::load(false);
        stars.set(&v[0], 2);
        stars.set(&v[2], 5);
        order(&mut v, s, desc, meta, &stars, 1);
        v.iter().map(|i| i.name.clone()).collect()
    }

    #[test]
    fn sorting() {
        let none = HashMap::new();
        assert_eq!(sorted(Sort::Name, false, &none), ["a1.png", "b2.arw", "b10.jpg"]);
        assert_eq!(sorted(Sort::Name, true, &none), ["b10.jpg", "b2.arw", "a1.png"]);
        assert_eq!(sorted(Sort::Size, true, &none), ["b2.arw", "a1.png", "b10.jpg"]);
        assert_eq!(sorted(Sort::Type, false, &none), ["b2.arw", "b10.jpg", "a1.png"]);
        assert_eq!(sorted(Sort::Rating, true, &none), ["a1.png", "b10.jpg", "b2.arw"]);
        // Without a date always last.
        assert_eq!(sorted(Sort::Modified, false, &none), ["b2.arw", "b10.jpg", "a1.png"]);
        assert_eq!(sorted(Sort::Modified, true, &none), ["b10.jpg", "b2.arw", "a1.png"]);
        let v = items();
        let taken = |s: &str| Meta { taken: Some(s.into()), size: [0, 0], more: None };
        let meta = HashMap::from([
            (v[0].id, taken("2020:01:01 10:00:00")),
            (v[2].id, taken("2024:01:01 10:00:00")),
        ]);
        assert_eq!(sorted(Sort::Taken, true, &meta), ["a1.png", "b10.jpg", "b2.arw"]);
        assert_eq!(sorted(Sort::Random, false, &none).len(), 3);
    }

    #[test]
    fn file_from_finder_opens_full_screen() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), samples.join("Mountains"), None);
        app.keep_settings = true;
        app.stars = Stars::Exactly(5);
        let wait = |app: &mut App| {
            for _ in 0..200 {
                app.poll(&ctx);
                if !app.scanning {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&mut app);
        let shown = |app: &App| app.viewer.as_ref().map(|v| app.view[v.index].name.clone());
        app.open_path(samples.join("Landscape 12.raf"));
        wait(&mut app);
        assert_eq!(shown(&app).as_deref(), Some("Landscape 12.raf"));
        assert_eq!(app.fullscreen, Some(true));
        // Another one from the same folder at once, without reading the disk.
        app.open_path(samples.join("Landscape 03.jpg"));
        assert_eq!(shown(&app).as_deref(), Some("Landscape 03.jpg"));
        app.open_path(samples.join("not there.jpg"));
        wait(&mut app);
        assert_eq!((shown(&app), app.fullscreen), (None, Some(false)));
        app.open_path(samples.join("Mountains"));
        assert!(app.folder.ends_with("Mountains") && app.viewer.is_none());
    }

    /// Tens of thousands of photos from thousands of nested folders must not hold the window.
    #[test]
    fn many_nested_folders_do_not_block() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), std::env::temp_dir().join("blesk-none"), None);
        app.keep_settings = true;
        let (tx, rx) = std::sync::mpsc::channel();
        app.scanner.inbox = rx;
        app.search = "17".into();
        let (batches, each) = (1500, 60);
        for b in 0..batches {
            let item = |n: usize| {
                let ext = if n % 2 == 0 { "arw" } else { "jpg" };
                Arc::new(crate::scan::make_item(format!("/none/{b}/DSC{:05}.{ext}", n / 2).into(), 1, 1, 1, 1, false).unwrap())
            };
            let listing = crate::scan::Listing { items: (0..each).map(item).collect(), ..Default::default() };
            tx.send(Msg::Folder { ticket: app.ticket, listing, ok: true, done: b + 1 == batches, append: true }).unwrap();
        }
        let start = std::time::Instant::now();
        app.poll(&ctx);
        let all = start.elapsed();
        assert_eq!(app.items.len(), batches * each);
        let start = std::time::Instant::now();
        app.refresh();
        println!("all batches {all:?}, one refresh {:?}", start.elapsed());
        assert!(all < std::time::Duration::from_secs(1), "{all:?}");
        assert!(!app.scanning && !app.view.is_empty());
    }

    /// Measures a search below a folder with 90 thousand real files.
    #[test]
    #[ignore = "makes many files and takes half a minute"]
    fn search_below_a_large_folder() {
        let dir = std::env::temp_dir().join(format!("blesk-large-{}", std::process::id()));
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/Landscape 01.jpg");
        std::fs::create_dir_all(&dir).unwrap();
        let one = dir.join("one.jpg");
        let small = decode::quick(&crate::scan::make_item(from.clone(), 1, 1, 1, 1, false).unwrap(), 600, None, &|| true).unwrap().px;
        assert!(crate::mac::save_edited(&small, &from, &one));
        for d in 0..1500 {
            let d = dir.join(format!("{d}"));
            std::fs::create_dir(&d).unwrap();
            for n in 0..60 {
                std::fs::hard_link(&one, d.join(format!("DSC{n:05}.jpg"))).unwrap();
            }
        }
        let ctx = egui::Context::default();
        let set = Settings { similar: true, eyes: true, thumb: THUMB_MIN, ..Settings::default() };
        let mut app = App::new(&ctx, set, dir.clone(), None);
        app.keep_settings = true;
        app.search = "17".into();
        (app.deep, app.deep_search) = (true, true);
        app.rescan();
        let usage = || unsafe {
            let mut u: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut u);
            (u.ru_utime.tv_sec as f64 + u.ru_utime.tv_usec as f64 / 1e6 + u.ru_stime.tv_sec as f64 + u.ru_stime.tv_usec as f64 / 1e6, u.ru_maxrss >> 20)
        };
        let (start, mut worst, mut last) = (std::time::Instant::now(), 0.0f64, usage().0);
        for second in 1..=16 {
            while start.elapsed().as_secs() < second {
                let t = std::time::Instant::now();
                app.poll(&ctx);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2560.0, 1440.0));
                ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| app.show_browser(ui)).textures_delta.clear();
                worst = worst.max(t.elapsed().as_secs_f64());
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            let (cpu, mb) = usage();
            println!("{second} s: {} photos, {} shown, scanning {}, longest frame {:.0} ms, {:.1} cores, at most {mb} MB, thumbnails {:?}, reading {} {}", app.items.len(), app.view.len(), app.scanning, worst * 1000.0, cpu - last, app.thumbs.state(), app.indexer.is_some(), app.star_reader.is_some());
            if second == 16 {
                assert!(cpu - last < 1.0 && mb < 1500, "it must come to rest");
            }
            (worst, last) = (0.0, cpu);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(app.items.len(), 90_001);
    }

    #[test]
    fn search_goes_below_and_returns() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), samples.clone(), None);
        app.keep_settings = true;
        let wait = |app: &mut App| {
            for _ in 0..300 {
                app.poll(&ctx);
                if !app.scanning {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&mut app);
        let here = app.view.len();
        app.search = "mountains".into();
        app.refresh();
        assert_eq!((app.view.len(), app.shown_folders.len()), (0, 1), "only the folder itself");
        (app.deep, app.deep_search) = (true, true);
        app.rescan();
        wait(&mut app);
        assert!(!app.view.is_empty() && app.view.iter().all(|i| i.path.parent().unwrap().ends_with("Mountains")));
        app.search.clear();
        app.refresh();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.show_browser(ui));
        wait(&mut app);
        assert!(!app.deep && !app.deep_search);
        assert_eq!(app.view.len(), here, "everything is as it was");
    }

    /// With mouse and keys like a person: painting, eraser, undo, removal, saving and deleting.
    #[test]
    fn editing_by_hand() {
        use crate::mask::Area;
        use egui::{Event, Key, Modifiers, PointerButton, pos2};
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let dir = std::env::temp_dir().join(format!("blesk-by-hand-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["Landscape 01.jpg", "Landscape 04.jpg"] {
            std::fs::copy(samples.join(n), dir.join(n)).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), dir.clone(), None);
        app.ratings = Ratings::load(false);
        let mut time = 0.0;
        let mut frame = |app: &mut App, mut events: Vec<Event>, modifiers: Modifiers| {
            time += 0.05;
            events.insert(0, Event::ModifiersChanged(modifiers));
            let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1360.0, 860.0));
            let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), max_texture_side: Some(8192), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                app.poll(&ctx);
                app.poll_actions();
                if app.compare.is_some() { app.show_compare(ui, 1200) } else if app.viewer.is_some() { app.show_viewer(ui, 1200) } else { app.show_browser(ui) }
                app.overlays(&ctx);
            });
            out.textures_delta.clear();
        };
        type Frame<'a> = &'a mut dyn FnMut(&mut App, Vec<Event>, Modifiers);
        fn until(app: &mut App, frame: Frame, done: impl Fn(&mut App) -> bool) {
            for _ in 0..600 {
                frame(app, Vec::new(), Modifiers::NONE);
                if done(app) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("waited too long");
        }
        fn key(app: &mut App, frame: Frame, key: Key, modifiers: Modifiers) {
            for pressed in [true, false] {
                frame(app, vec![Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }], modifiers);
            }
        }
        fn drag(app: &mut App, frame: Frame, from: [f32; 2], to: [f32; 2]) {
            let at = |k: f32| pos2(from[0] + (to[0] - from[0]) * k, from[1] + (to[1] - from[1]) * k);
            let button = |k, pressed| Event::PointerButton { pos: at(k), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            frame(app, vec![Event::PointerMoved(at(0.0))], Modifiers::NONE);
            frame(app, vec![button(0.0, true)], Modifiers::NONE);
            for i in 1..=8 {
                frame(app, vec![Event::PointerMoved(at(i as f32 / 8.0))], Modifiers::NONE);
            }
            frame(app, vec![button(1.0, false)], Modifiers::NONE);
            frame(app, Vec::new(), Modifiers::NONE);
        }
        fn look(app: &mut App) -> &mut crate::edit::Look {
            &mut app.viewer.as_mut().unwrap().editor().unwrap().look
        }
        fn strokes(app: &mut App) -> Vec<f32> {
            let Area::Brush(s) = &look(app).locals[0].parts[0].area else { panic!() };
            s.iter().map(|s| s.value).collect()
        }
        until(&mut app, &mut frame, |a| !a.scanning && a.view.len() == 2);
        // The same place of the photo stays under the cursor when Z zooms in the comparison.
        let first = app.view[0].clone();
        app.start_compare(&ctx, &first);
        frame(&mut app, vec![Event::PointerMoved(pos2(200.0, 380.0))], Modifiers::NONE);
        key(&mut app, &mut frame, Key::Z, Modifiers::NONE);
        let c = app.compare.as_ref().unwrap();
        assert!(c.zoom == Some(1.0) && c.center.x < 0.45, "{:?} {:?}", c.zoom, c.center);
        key(&mut app, &mut frame, Key::Z, Modifiers::NONE);
        assert!(app.compare.as_ref().unwrap().zoom.is_none());
        app.compare = None;

        app.open_photo(1);
        app.viewer.as_mut().unwrap().start_edit(crate::actions::First::None);
        until(&mut app, &mut frame, |a| a.viewer.as_ref().is_some_and(Viewer::drawn));

        // Z zooms to the place under the cursor and back.
        let mut zoomed = |app: &mut App, at: [f32; 2]| {
            frame(app, vec![Event::PointerMoved(pos2(at[0], at[1]))], Modifiers::NONE);
            key(app, &mut frame, Key::Z, Modifiers::NONE);
            let e = app.viewer.as_mut().unwrap().editor().unwrap();
            let got = (e.zoom, e.pan);
            key(app, &mut frame, Key::Z, Modifiers::NONE);
            let e = app.viewer.as_mut().unwrap().editor().unwrap();
            assert!(e.zoom.is_none() && e.pan == egui::Vec2::ZERO);
            got
        };
        let (a, b) = (zoomed(&mut app, [600.0, 350.0]), zoomed(&mut app, [800.0, 450.0]));
        assert!(a.0 == Some(1.0) && b.0 == Some(1.0), "{a:?} {b:?}");
        assert!(a.1.x > b.1.x + 20.0 && a.1.y > b.1.y + 10.0, "{a:?} {b:?}");

        key(&mut app, &mut frame, Key::B, Modifiers::NONE);
        drag(&mut app, &mut frame, [700.0, 420.0], [840.0, 420.0]);
        assert_eq!(strokes(&mut app), [1.0]);
        Arc::make_mut(&mut look(&mut app).locals)[0].look.exposure = 1.5;
        frame(&mut app, Vec::new(), Modifiers::NONE);
        key(&mut app, &mut frame, Key::X, Modifiers::NONE);
        drag(&mut app, &mut frame, [760.0, 420.0], [780.0, 420.0]);
        assert_eq!(strokes(&mut app), [1.0, 0.0]);
        assert_eq!(look(&mut app).locals[0].look.exposure, 1.5, "the eraser leaves the settings alone");
        key(&mut app, &mut frame, Key::Z, Modifiers::COMMAND);
        assert_eq!(strokes(&mut app), [1.0]);
        key(&mut app, &mut frame, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(strokes(&mut app), [1.0, 0.0]);

        // The same brush takes from and adds to a layer by brightness, corrections do not pile up.
        let editor = |a: &mut App, f: &dyn Fn(&mut crate::editor::Editor)| f(a.viewer.as_mut().unwrap().editor().unwrap());
        editor(&mut app, &|e| e.add_layer(crate::editor::Kind::Light.start(), "Jas"));
        for k in [Key::X, Key::B, Key::X] {
            key(&mut app, &mut frame, k, Modifiers::NONE);
            drag(&mut app, &mut frame, [700.0, 420.0], [840.0, 420.0]);
        }
        editor(&mut app, &|e| {
            assert!(e.show_mask);
            let l = e.layer().unwrap();
            assert_eq!(l.parts.iter().map(|p| p.value).collect::<Vec<_>>(), [1.0, 0.0, 1.0]);
            let Area::Brush(added) = &l.parts[2].area else { panic!() };
            assert_eq!(added.iter().map(|s| s.value).collect::<Vec<_>>(), [1.0, 0.0]);
            assert!(added.iter().all(|s| s.dabs.len() > 3), "the stroke goes into both parts");
            e.remove_layer(1);
        });

        // A gradient next to a brush starts its own layer.
        key(&mut app, &mut frame, Key::L, Modifiers::NONE);
        drag(&mut app, &mut frame, [700.0, 300.0], [700.0, 500.0]);
        assert_eq!(look(&mut app).locals.len(), 2);
        key(&mut app, &mut frame, Key::Q, Modifiers::NONE);
        drag(&mut app, &mut frame, [650.0, 600.0], [680.0, 600.0]);
        assert_eq!(look(&mut app).spots.len(), 1);
        until(&mut app, &mut frame, |a| a.viewer.as_ref().is_some_and(Viewer::drawn));

        // Copying edits does not take layers or repairs.
        look(&mut app).contrast = 0.25;
        key(&mut app, &mut frame, Key::C, Modifiers::COMMAND | Modifiers::SHIFT);
        assert!(app.copied.as_ref().is_some_and(|l| l.contrast == 0.25 && l.locals.is_empty() && l.spots.is_empty()));
        key(&mut app, &mut frame, Key::E, Modifiers::NONE);
        assert!(app.viewer.as_mut().unwrap().editor().is_none());
        app.saver.finish();
        until(&mut app, &mut frame, |a| settings::known(&a.view[1]).is_some_and(|s| s.look.spots.len() == 1));
        app.rescan();
        until(&mut app, &mut frame, |a| !a.scanning && a.star_reader.is_none());
        let saved = settings::of(&app.view[1]).look.clone();
        assert_eq!((saved.locals.len(), saved.spots.len(), saved.contrast), (2, 1, 0.25));
        assert_eq!(saved.locals[0].look.exposure, 1.5);

        // Disk without Trash: Esc keeps the photo, Enter deletes it.
        let gone = app.view[1].clone();
        app.doomed = Some((vec![gone.clone()], false));
        frame(&mut app, Vec::new(), Modifiers::NONE);
        key(&mut app, &mut frame, Key::Escape, Modifiers::NONE);
        assert!(app.doomed.is_none() && gone.path.exists() && app.viewer.is_some());
        app.doomed = Some((vec![gone.clone()], false));
        frame(&mut app, Vec::new(), Modifiers::NONE);
        key(&mut app, &mut frame, Key::Enter, Modifiers::NONE);
        until(&mut app, &mut frame, |a| a.view.len() == 1);
        assert!(!gone.path.exists() && dir.join("Landscape 01.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole way: an edit from the editor shows at once, is written to disk and the photo stays the same one.
    #[test]
    fn edits_and_stars_reach_the_disk() {
        use crate::edit::Look;
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let dir = std::env::temp_dir().join(format!("blesk-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(samples.join("Landscape 02.raf"), dir.join("a.raf")).unwrap();
        std::fs::copy(samples.join("Landscape 04.jpg"), dir.join("b.jpg")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), dir.clone(), None);
        app.ratings = Ratings::load(false);
        let wait = |app: &mut App, done: &dyn Fn(&App) -> bool| {
            for _ in 0..500 {
                app.poll(&ctx);
                app.poll_actions();
                if done(app) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("waited too long");
        };
        wait(&mut app, &|a| !a.scanning && a.star_reader.is_none() && a.view.len() == 2);
        let look = Look { exposure: 1.0, ..Look::default() };
        for n in 0..2 {
            let item = app.view[n].clone();
            app.keep_look(&item, look.clone(), None, [0, 0], false);
            assert_eq!(settings::of(&item).look.exposure, 1.0, "it should show at once");
            // Stars right after an edit, still with the old id of the photo.
            app.rate(&[item], 4);
        }
        app.saver.finish();
        wait(&mut app, &|a| a.view[0].side.is_some() && a.view.iter().all(|i| settings::known(i).is_some_and(|s| s.stars == Some(4))));
        app.rescan();
        wait(&mut app, &|a| !a.scanning && a.star_reader.is_none());
        for i in &app.view {
            let s = settings::of(i);
            assert_eq!((s.look.exposure, s.stars, app.ratings.get(i)), (1.0, Some(4), 4), "{}", i.name);
        }
        // What Lightroom changes, Blesk sees too.
        let x = dir.join("a.xmp");
        let t = std::fs::read_to_string(&x).unwrap();
        std::fs::write(&x, t.replace("xmp:Rating=\"4\"", "xmp:Rating=\"2\" ").replace("+1.00", "-1.500")).unwrap();
        app.rescan();
        wait(&mut app, &|a| !a.scanning && a.star_reader.is_none());
        assert_eq!((settings::of(&app.view[0]).look.exposure, app.ratings.get(&app.view[0])), (-1.5, 2));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn language_is_chosen_by_the_globe() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Settings::default(), samples, None);
        app.keep_settings = true;
        // One frame, optionally with a press or release; returns where the texts are.
        let mut frame = |click: Option<(egui::Pos2, bool)>| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
            let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            if let Some((pos, pressed)) = click {
                raw.events.push(egui::Event::PointerMoved(pos));
                let (button, modifiers) = (egui::PointerButton::Primary, Default::default());
                raw.events.push(egui::Event::PointerButton { pos, button, pressed, modifiers });
            }
            let mut out = ctx.run_ui(raw, |ui| app.show_browser(ui));
            out.textures_delta.clear();
            let text = |s: &egui::epaint::ClippedShape| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect().center())),
                _ => None,
            };
            (app.set.lang, out.shapes.iter().filter_map(text).collect::<Vec<_>>())
        };
        frame(None);
        let globe = egui::pos2(1336.0, 20.0);
        for click in [Some((globe, true)), Some((globe, false)), None] {
            frame(click);
        }
        let texts = frame(None).1;
        for (l, name) in Lang::ALL {
            assert!(texts.iter().any(|t| t.0 == name), "{l:?} is offered");
        }
        let at = texts.iter().find(|t| t.0 == "Slovenčina").unwrap().1;
        frame(Some((at, true)));
        assert_eq!(frame(Some((at, false))).0, Lang::Sk);
    }

    #[test]
    fn settings_round_trip() {
        let s = Settings {
            grid: false,
            thumb: 222.0,
            sort: Sort::Taken,
            desc: true,
            strip: 64.0,
            folder: Some("/a b/č=d".into()),
            asked: true,
            lang: Lang::Sk,
            pair: false,
            hold: true,
            similar: true,
            eyes: true,
            content: true,
            people: true,
            learned: false,
            updates: false,
            checked: 77,
            skipped: "1.2.3".into(),
            import_to: "/x = y".into(),
            import_backup: Some("/Volumes/b".into()),
            import_twice: true,
            import_layout: import::Layout::One,
            export: export::Recipe { long: 2048, text: "© me".into(), ..Default::default() },
            pins: vec!["/a b".into(), "/c=d".into()],
        };
        assert_eq!(Settings::parse(&s.text()).text(), s.text());
        assert_eq!(Settings::parse(&s.text()).pins, s.pins);
        assert_eq!(Settings::parse("thumb=99999\nnonsense").thumb, THUMB_MAX);
        // Settings from before languages, or from a newer version: English.
        assert!(Settings::parse("sort=taken").lang == Lang::En && Settings::parse("lang=xx").lang == Lang::En);
    }
}
