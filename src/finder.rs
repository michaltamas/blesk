//! Cooperation with Finder: receiving opened photos and being the default application.

use crate::decode;
use crate::mac;
use eframe::egui;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{msg_send, sel};
use std::ffi::{CStr, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const BUNDLE: &str = "app.blesk.fotky";

static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKE: OnceLock<egui::Context> = OnceLock::new();

pub fn push(p: PathBuf) {
    if let Ok(mut o) = OPENED.lock() {
        o.push(p);
    }
    if let Some(c) = WAKE.get() {
        c.request_repaint();
    }
}

/// What Finder has sent since the last call; of several photos the first is enough.
pub fn take() -> Option<PathBuf> {
    std::mem::take(&mut *OPENED.lock().ok()?).into_iter().next()
}

pub fn wake_with(ctx: &egui::Context) {
    let _ = WAKE.set(ctx.clone());
}

extern "C-unwind" fn open_urls(_: *mut AnyObject, _: Sel, _: *mut AnyObject, urls: *mut AnyObject) {
    if urls.is_null() {
        return;
    }
    // SAFETY: the system calls on the main thread with an array of NSURL; the path is copied at once.
    unsafe {
        let n: usize = msg_send![urls, count];
        for i in 0..n {
            let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
            let file: bool = msg_send![url, isFileURL];
            if !file {
                continue;
            }
            let path: *const c_char = msg_send![url, fileSystemRepresentation];
            if !path.is_null() {
                push(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()).into());
            }
        }
    }
}

/// The windowing library does not pass opened files on, so that is added to it here.
/// Called after the event loop is created and before it runs.
pub fn listen() -> bool {
    let Some(class) = AnyClass::get(c"WinitApplicationDelegate") else { return false };
    // SAFETY: the function signature matches `application:openURLs:` (void, id, SEL, id, id).
    unsafe {
        let f: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject) = open_urls;
        let imp: Imp = std::mem::transmute(f);
        let class = std::ptr::from_ref(class).cast_mut();
        objc2::ffi::class_addMethod(class, sel!(application:openURLs:), imp, c"v@:@@".as_ptr()).as_bool()
    }
}

/// Running as a bundled app? Finder can only open files with that.
pub fn bundled() -> bool {
    std::env::current_exe().is_ok_and(|p| p.to_string_lossy().ends_with(".app/Contents/MacOS/Blesk"))
}

/// Photo types worth opening here. PSD, icons and the like stay with their own programs.
fn photo_types() -> Vec<String> {
    let common = ["jpg", "png", "heic", "heif", "avif", "tif", "webp", "bmp", "jp2", "jxl", "mpo"];
    let mut out: Vec<String> = common
        .iter()
        .chain(decode::RAW)
        .filter_map(|e| mac::type_name(e))
        .filter(|t| !t.starts_with("dyn."))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// How many photo types open elsewhere.
pub fn elsewhere() -> usize {
    photo_types()
        .iter()
        .filter(|t| !mac::opener(t).is_some_and(|o| o.eq_ignore_ascii_case(BUNDLE)))
        .count()
}

/// Makes this app the default for photos. Called only after the user clicks.
pub fn become_default() -> usize {
    for t in photo_types() {
        mac::set_opener(&t, BUNDLE);
    }
    elsewhere()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photo_types_are_known() {
        let t = photo_types();
        for want in ["public.jpeg", "public.heic", "com.sony.arw-raw-image", "com.fuji.raw-image"] {
            assert!(t.iter().any(|x| x == want), "{want} is missing from {t:?}");
        }
        assert!(!t.iter().any(|x| x.contains("photoshop")));
        assert!(mac::opener("public.jpeg").is_some());
    }
}
