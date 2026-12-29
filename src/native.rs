//! Parts of the window that macOS draws itself: playing a video and the map. They lie above the picture drawn by
//! the app and their libraries are loaded only when they are needed for the first time.

use crate::mac::Pixels;
use eframe::egui::{Color32, Rect};
use objc2::encode::{Encode, Encoding};
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send};
use std::ffi::{CStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

type Obj = *mut AnyObject;

macro_rules! plain {
    ($name:ident { $($f:ident: $t:ty),* }, $id:literal) => {
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Default)]
        struct $name { $($f: $t),* }
        // SAFETY: the same layout as the structure of this name in the system.
        unsafe impl Encode for $name {
            const ENCODING: Encoding = Encoding::Struct($id, &[$(<$t>::ENCODING),*]);
        }
    };
}
plain!(Point { x: f64, y: f64 }, "CGPoint");
plain!(Size { w: f64, h: f64 }, "CGSize");
plain!(Frame { at: Point, size: Size }, "CGRect");
plain!(Time { value: i64, scale: i32, flags: u32, epoch: i64 }, "?");
// SAFETY: a pointer to the structure above.
unsafe impl objc2::RefEncode for Time {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Time::ENCODING);
}
plain!(Coordinate { lat: f64, lon: f64 }, "CLLocationCoordinate2D");
plain!(Span { lat: f64, lon: f64 }, "?");
plain!(Region { center: Coordinate, span: Span }, "?");

/// Loads a system library once; `false` when it is not there.
fn library(at: &OnceLock<bool>, path: &CStr) -> bool {
    // SAFETY: a system library, the text ends with zero.
    *at.get_or_init(|| !unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) }.is_null())
}

/// An object released when it is no longer needed.
struct Kept(Obj);

impl Kept {
    fn new(o: Obj) -> Option<Kept> {
        if o.is_null() { None } else { Some(Kept(o)) }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { msg_send![self.0, release] }
    }
}

fn text(s: &str) -> Option<Kept> {
    // SAFETY: the bytes are copied; 4 = UTF-8.
    unsafe {
        let o: Obj = msg_send![class!(NSString), alloc];
        Kept::new(msg_send![o, initWithBytes: s.as_ptr().cast::<c_void>(), length: s.len(), encoding: 4usize])
    }
}

fn address(p: &Path) -> Option<Obj> {
    let s = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    // SAFETY: the path is copied, the result lives until the end of the pool.
    let u: Obj = unsafe {
        msg_send![class!(NSURL), fileURLWithFileSystemRepresentation: s.as_ptr(), isDirectory: false, relativeToURL: std::ptr::null_mut::<AnyObject>()]
    };
    (!u.is_null()).then_some(u)
}

// ---------------------------------------------------------------- a view above the picture

/// A system view placed in the window. Used only from the main thread.
struct Pane {
    view: Kept,
    /// The view the app draws into.
    under: Obj,
    shown: bool,
}

impl Pane {
    /// # Safety
    /// `view` must be an NSView and this the main thread.
    unsafe fn new(view: Kept) -> Option<Pane> {
        unsafe {
            let app: Obj = msg_send![class!(NSApplication), sharedApplication];
            let all: Obj = msg_send![app, windows];
            let n: usize = msg_send![all, count];
            // The first window that can have the keys is the one of the app; panels are not.
            let under = (0..n).find_map(|i| {
                let w: Obj = msg_send![all, objectAtIndex: i];
                let main: bool = msg_send![w, canBecomeMainWindow];
                let v: Obj = msg_send![w, contentView];
                (main && !v.is_null()).then_some(v)
            })?;
            let () = msg_send![view.0, setHidden: true];
            let () = msg_send![under, addSubview: view.0];
            Some(Pane { view, under, shown: false })
        }
    }

    /// Where the view should be, from the left top corner; `None` hides it.
    fn place(&mut self, r: Option<Rect>) {
        // SAFETY: both views exist as long as the window; the main thread.
        unsafe {
            if let Some(r) = r {
                let flipped: bool = msg_send![self.under, isFlipped];
                let whole: Frame = msg_send![self.under, bounds];
                let y = if flipped { r.top() as f64 } else { whole.size.h - r.bottom() as f64 };
                let f = Frame { at: Point { x: r.left() as f64, y }, size: Size { w: r.width() as f64, h: r.height() as f64 } };
                let () = msg_send![self.view.0, setFrame: f];
                // The keys stay with the app, even after a click into the view.
                let w: Obj = msg_send![self.under, window];
                let now: Obj = if w.is_null() { w } else { msg_send![w, firstResponder] };
                if !w.is_null() && now != self.under {
                    let _: bool = msg_send![w, makeFirstResponder: self.under];
                }
            }
            if r.is_some() != self.shown {
                self.shown = r.is_some();
                let () = msg_send![self.view.0, setHidden: !self.shown];
            }
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: the main thread; the view is still ours.
        unsafe { msg_send![self.view.0, removeFromSuperview] }
    }
}

// ---------------------------------------------------------------- video

fn video_library() -> bool {
    static AV: OnceLock<bool> = OnceLock::new();
    library(&AV, c"/System/Library/Frameworks/AVFoundation.framework/AVFoundation")
}

/// What is known about a video without playing it.
#[derive(Debug, Default)]
pub struct Film {
    pub size: [u32; 2],
    pub seconds: f64,
    /// Unix seconds.
    pub taken: Option<i64>,
}

fn asset(path: &Path) -> Option<Kept> {
    if !video_library() {
        return None;
    }
    let kind = AnyClass::get(c"AVURLAsset")?;
    // SAFETY: the path is copied; the asset is retained.
    unsafe {
        let a: Obj = msg_send![kind, assetWithURL: address(path)?];
        let a: Obj = if a.is_null() { a } else { msg_send![a, retain] };
        Kept::new(a)
    }
}

/// A picture from the start of a video. `longest` limits its longer side.
pub fn poster(path: &Path, longest: u32) -> Option<crate::mac::Picture<'static>> {
    autoreleasepool(|_| unsafe {
        let a = asset(path)?;
        let made: Obj = msg_send![AnyClass::get(c"AVAssetImageGenerator")?, alloc];
        let g = Kept::new(msg_send![made, initWithAsset: a.0])?;
        let () = msg_send![g.0, setAppliesPreferredTrackTransform: true];
        let side = longest as f64;
        let () = msg_send![g.0, setMaximumSize: Size { w: side, h: side }];
        let long: Time = msg_send![a.0, duration];
        // The beginning is often black, a tenth of the way in there is usually something to see.
        let secs = if long.scale > 0 { long.value as f64 / long.scale as f64 } else { 0.0 };
        let at = Time { value: (secs * 100.0).clamp(0.0, 5000.0) as i64, scale: 1000, flags: 1, epoch: 0 };
        let none = std::ptr::null_mut::<c_void>();
        let img: *mut CgImage = msg_send![g.0, copyCGImageAtTime: at, actualTime: none.cast::<Time>(), error: none.cast::<Obj>()];
        crate::mac::Picture::owned(img.cast_const().cast())
    })
}

#[repr(C)]
struct CgImage {
    _p: [u8; 0],
}
// SAFETY: an opaque type of CoreGraphics.
unsafe impl objc2::RefEncode for CgImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

pub fn film(path: &Path) -> Option<Film> {
    autoreleasepool(|_| unsafe {
        let a = asset(path)?;
        let long: Time = msg_send![a.0, duration];
        let mut out = Film { seconds: if long.scale > 0 { long.value as f64 / long.scale as f64 } else { 0.0 }, ..Film::default() };
        let when: Obj = msg_send![a.0, creationDate];
        if !when.is_null() {
            let d: Obj = msg_send![when, dateValue];
            if !d.is_null() {
                let s: f64 = msg_send![d, timeIntervalSince1970];
                // Cameras without a clock write the beginning of 1904.
                out.taken = Some(s as i64).filter(|s| *s > 300_000_000);
            }
        }
        // One frame says the size with the rotation already applied.
        let p = poster(path, 40_000)?;
        out.size = p.size().map(|n| n as u32);
        Some(out)
    })
}

/// A playing video with the controls of macOS.
pub struct Player {
    pane: Pane,
    player: Kept,
}

impl Player {
    pub fn new(path: &Path) -> Option<Player> {
        static KIT: OnceLock<bool> = OnceLock::new();
        if !video_library() || !library(&KIT, c"/System/Library/Frameworks/AVKit.framework/AVKit") {
            return None;
        }
        // SAFETY: called while drawing, so on the main thread.
        autoreleasepool(|_| unsafe {
            let p: Obj = msg_send![AnyClass::get(c"AVPlayer")?, alloc];
            let player = Kept::new(msg_send![p, initWithURL: address(path)?])?;
            let v: Obj = msg_send![AnyClass::get(c"AVPlayerView")?, alloc];
            let v = Kept::new(msg_send![v, initWithFrame: Frame::default()])?;
            // 2 = controls floating over the picture.
            let () = msg_send![v.0, setControlsStyle: 2isize];
            let () = msg_send![v.0, setPlayer: player.0];
            let pane = Pane::new(v)?;
            let () = msg_send![player.0, play];
            Some(Player { pane, player })
        })
    }

    pub fn place(&mut self, r: Option<Rect>) {
        self.pane.place(r);
    }

    pub fn toggle(&self) {
        // SAFETY: the player lives with `self`; the main thread.
        unsafe {
            let rate: f32 = msg_send![self.player.0, rate];
            if rate != 0.0 {
                return msg_send![self.player.0, pause];
            }
            let now: Time = msg_send![self.player.0, currentTime];
            let item: Obj = msg_send![self.player.0, currentItem];
            if !item.is_null() {
                let end: Time = msg_send![item, duration];
                let secs = |t: Time| t.value as f64 / t.scale.max(1) as f64;
                if end.scale > 0 && secs(now) >= secs(end) - 0.05 {
                    let () = msg_send![self.player.0, seekToTime: Time { value: 0, scale: 1, flags: 1, epoch: 0 }];
                }
            }
            msg_send![self.player.0, play]
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: as above; the sound must stop at once.
        unsafe { msg_send![self.player.0, pause] }
    }
}

// ---------------------------------------------------------------- map

/// The map of macOS with pins. Its pictures come from Apple the same way as in the Maps app.
pub struct Map {
    pane: Pane,
    pins: Vec<Kept>,
}

impl Map {
    pub fn new() -> Option<Map> {
        static KIT: OnceLock<bool> = OnceLock::new();
        if !library(&KIT, c"/System/Library/Frameworks/MapKit.framework/MapKit") {
            return None;
        }
        // SAFETY: called while drawing, so on the main thread.
        autoreleasepool(|_| unsafe {
            let v: Obj = msg_send![AnyClass::get(c"MKMapView")?, alloc];
            let v = Kept::new(msg_send![v, initWithFrame: Frame { size: Size { w: 600.0, h: 400.0 }, ..Frame::default() }])?;
            let () = msg_send![v.0, setShowsZoomControls: true];
            Some(Map { pane: Pane::new(v)?, pins: Vec::new() })
        })
    }

    pub fn place(&mut self, r: Option<Rect>) {
        self.pane.place(r);
    }

    /// Latitude and longitude of the middle and how many degrees are visible.
    pub fn region(&self) -> [f64; 4] {
        // SAFETY: the main thread, a plain value.
        let r: Region = unsafe { msg_send![self.pane.view.0, region] };
        [r.center.lat, r.center.lon, r.span.lat, r.span.lon]
    }

    pub fn show(&mut self, [lat, lon, a, b]: [f64; 4], smooth: bool) {
        let r = Region { center: Coordinate { lat, lon }, span: Span { lat: a.clamp(0.002, 150.0), lon: b.clamp(0.002, 300.0) } };
        // SAFETY: the values are in the allowed range, others would raise an exception.
        unsafe {
            let r: Region = msg_send![self.pane.view.0, regionThatFits: r];
            msg_send![self.pane.view.0, setRegion: r, animated: smooth]
        }
    }

    pub fn set_pins(&mut self, all: &[([f32; 2], String)]) {
        // SAFETY: the main thread; the map keeps the pins and so do we.
        autoreleasepool(|_| unsafe {
            for p in self.pins.drain(..) {
                let () = msg_send![self.pane.view.0, removeAnnotation: p.0];
            }
            let Some(kind) = AnyClass::get(c"MKPointAnnotation") else { return };
            for ([lat, lon], name) in all {
                let p: Obj = msg_send![kind, new];
                let (Some(p), Some(t)) = (Kept::new(p), text(name)) else { continue };
                let () = msg_send![p.0, setCoordinate: Coordinate { lat: *lat as f64, lon: *lon as f64 }];
                let () = msg_send![p.0, setTitle: t.0];
                let () = msg_send![self.pane.view.0, addAnnotation: p.0];
                self.pins.push(p);
            }
        });
    }

    /// The pin a person clicked.
    pub fn chosen(&self) -> Option<usize> {
        // SAFETY: the main thread; the array lives until the end of the pool.
        autoreleasepool(|_| unsafe {
            let all: Obj = msg_send![self.pane.view.0, selectedAnnotations];
            let n: usize = if all.is_null() { 0 } else { msg_send![all, count] };
            let one: Obj = if n == 0 { return None } else { msg_send![all, objectAtIndex: 0usize] };
            self.pins.iter().position(|p| p.0 == one)
        })
    }
}

/// Used when there is no picture in a video at all, for example only sound.
pub fn blank() -> Pixels {
    Pixels { size: [16, 9], px: vec![Color32::from_gray(24); 144] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a real video: `VIDEO=<file> cargo test --release video_facts -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn video_facts() {
        let p = std::path::PathBuf::from(std::env::var_os("VIDEO").unwrap());
        let t = std::time::Instant::now();
        let f = film(&p).unwrap();
        println!("{f:?} {:.0?}", t.elapsed());
        let t = std::time::Instant::now();
        println!("{:?} {:.0?}", poster(&p, 400).unwrap().size(), t.elapsed());
        assert!(f.size[0] > 0 && f.seconds > 0.0);
        assert!(film(Path::new("/nowhere.mp4")).is_none());
    }
}
