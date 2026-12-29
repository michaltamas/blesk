//! Presets: looks saved under a name. They are the same .xmp files Lightroom uses, so its presets work here too.

use crate::actions::{pasted, portable};
use crate::disk;
use crate::edit::Look;
use crate::lang::tr;
use crate::settings;
use crate::xmp::{BLESK, CRS, Doc};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct Preset {
    pub name: String,
    pub file: PathBuf,
    /// Saved in Blesk; the others belong to Lightroom and are only read.
    pub own: bool,
    doc: Doc,
}

type List = Arc<Vec<Arc<Preset>>>;
static ALL: Mutex<Option<List>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn folder() -> Option<PathBuf> {
    let d = disk::support_dir()?.join("presets");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// Presets of Lightroom and Camera Raw made by the user of this Mac.
fn lightroom() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/Adobe/CameraRaw/Settings"))
}

/// All presets sorted by name; they are read in the background and `ready` is called afterwards.
pub fn all(ready: impl FnOnce() + Send + 'static) -> List {
    if let Some(l) = ALL.lock().ok().and_then(|l| l.clone()) {
        return l;
    }
    if !BUSY.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            let l = load();
            if let Ok(mut all) = ALL.lock() {
                *all = Some(l);
            }
            BUSY.store(false, Ordering::SeqCst);
            ready();
        });
    }
    List::default()
}

/// The folder may have changed, it is read again next time.
pub fn refresh() {
    if let Ok(mut all) = ALL.lock() {
        *all = None;
    }
}

fn load() -> List {
    let mut out = Vec::new();
    for (dir, own) in [(folder(), true), (lightroom(), false)] {
        if let Some(d) = dir {
            gather(&d, own, 0, &mut out);
        }
    }
    out.sort_by_key(|p| (!p.own, p.name.to_lowercase()));
    Arc::new(out.into_iter().map(Arc::new).collect())
}

fn gather(dir: &Path, own: bool, depth: usize, out: &mut Vec<Preset>) {
    let Ok(files) = std::fs::read_dir(dir) else { return };
    for f in files.flatten().map(|f| f.path()) {
        if f.is_dir() {
            if depth < 2 {
                gather(&f, own, depth + 1, out);
            }
        } else if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
            && std::fs::metadata(&f).is_ok_and(|m| m.len() < 1 << 20)
            && let Some(p) = open(f, own)
        {
            out.push(p);
        }
    }
}

fn open(file: PathBuf, own: bool) -> Option<Preset> {
    let doc = Doc::from_bytes(&std::fs::read(&file).ok()?)?;
    // Camera profiles are in the same folder.
    if doc.get(CRS, "PresetType").is_some_and(|t| t != "Normal") {
        return None;
    }
    let named = doc.list(CRS, "Name").and_then(|l| l.into_iter().find(|n| !n.is_empty()));
    let name = named.or_else(|| Some(file.file_stem()?.to_string_lossy().into_owned()))?;
    Some(Preset { name, file, own, doc })
}

/// What belongs to one photo or describes the preset itself.
fn aside(name: &str) -> bool {
    const PARTS: [&str; 6] = ["Crop", "HasCrop", "Retouch", "MaskGroup", "Preset", "Supports"];
    const WHOLE: [&str; 12] = [
        "Name", "ShortName", "SortName", "Group", "Description", "UUID", "Cluster", "Copyright", "ContactInfo", "HasSettings",
        "Version", "AlreadyApplied",
    ];
    PARTS.iter().any(|p| name.starts_with(p)) || WHOLE.contains(&name) || name.ends_with("BasedCorrections")
}

impl Preset {
    /// The look of a photo with the preset; its own crop, layers and repairs stay.
    pub fn onto(&self, now: &Look, raw: bool) -> Look {
        if self.doc.get(BLESK, "Whole").is_some() {
            return pasted(&portable(&settings::read(&self.doc, true).look), now, raw).with_warmth(&self.doc, raw);
        }
        // A preset from Lightroom often changes only something, the rest stays as it is.
        let mut d = settings::pack(&portable(now), raw);
        d.overlay(&self.doc, CRS, aside);
        pasted(&portable(&settings::read(&d, raw).look), now, raw)
    }
}

impl Look {
    /// Temperature is written differently for a RAW and for an ordinary photo.
    fn with_warmth(mut self, d: &Doc, raw: bool) -> Look {
        if !raw {
            let l = settings::read(d, false).look;
            (self.temperature, self.tint) = (l.temperature, l.tint);
        }
        self
    }
}

/// Saves the look without what belongs only to the photo. The same name replaces the older preset.
pub fn save(name: &str, l: &Look, raw: bool) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(tr("The name can't be empty.").into());
    }
    let failed = || tr("The preset couldn't be saved.").to_owned();
    let mut d = settings::pack(&portable(l), raw);
    d.set(CRS, "PresetType", "Normal");
    d.set(CRS, "UUID", &settings::new_id());
    d.set_list(CRS, "Name", "Alt", &[name.to_owned()]);
    d.set(BLESK, "Whole", "True");
    let mut file: String = name.chars().map(|c| if c == '/' || c == ':' || c.is_control() { '-' } else { c }).take(80).collect();
    if file.starts_with('.') {
        file.insert(0, '_');
    }
    let to = folder().ok_or_else(failed)?.join(format!("{file}.xmp"));
    let mut done = false;
    disk::write_safely(&to, |t| {
        done = std::fs::write(t, d.text()).is_ok();
        done
    });
    if !done {
        return Err(failed());
    }
    refresh();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_preset_sets_the_whole_look() {
        let mut l = Look { exposure: 0.5, contrast: 0.3, white: Some([5600.0, 10.0]), ..Look::default() };
        l.shape.angle = 3.0;
        l.fine.grain = 0.4;
        let name = format!("Test {}", std::process::id());
        save(&name, &l, true).unwrap();
        let list = load();
        let p = list.iter().find(|p| p.name == name).unwrap();
        assert!(p.own);
        let mut now = Look { shadows: 0.7, ..Look::default() };
        now.shape.angle = -1.0;
        let got = p.onto(&now, true);
        assert_eq!((got.exposure, got.contrast, got.shadows, got.white), (0.5, 0.3, 0.0, Some([5600.0, 10.0])));
        assert_eq!((got.shape, got.fine.grain), (now.shape, 0.4));
        assert_eq!(p.onto(&now, false).white, None);
        std::fs::remove_file(&p.file).unwrap();
    }

    #[test]
    fn preset_from_lightroom_changes_only_its_part() {
        let text = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:PresetType="Normal" crs:UUID="A"
  crs:Contrast2012="+25" crs:HasSettings="True" crs:CropLeft="0.2" crs:HasCrop="True">
  <crs:Name><rdf:Alt><rdf:li xml:lang="x-default">Soft</rdf:li></rdf:Alt></crs:Name>
  <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 20</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let f = std::env::temp_dir().join(format!("blesk-preset-{}.xmp", std::process::id()));
        std::fs::write(&f, text).unwrap();
        let p = open(f.clone(), false).unwrap();
        std::fs::remove_file(&f).unwrap();
        assert_eq!(p.name, "Soft");
        let now = Look { exposure: 1.0, contrast: -0.5, ..Look::default() };
        let got = p.onto(&now, true);
        assert_eq!((got.exposure, got.contrast, got.shape), (1.0, 0.25, now.shape));
        assert!(got.extra.is_some());
    }
}
