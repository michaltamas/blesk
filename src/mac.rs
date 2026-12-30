//! A thin layer over the system's image decoding (ImageIO and CoreGraphics).
//! The system handles JPEG, HEIC, PNG, TIFF, PSD, WebP and most RAW formats, and reads a downscaled
//! JPEG directly at the reduced scale, which is much faster than reading the whole image.

use eframe::egui::Color32;
use objc2::runtime::AnyObject;
use std::ffi::c_void;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::OnceLock;

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    static kCFBooleanTrue: Ref;
    static kCFBooleanFalse: Ref;
    static kCFAllocatorNull: Ref;
    fn CFRelease(cf: Ref);
    fn CFGetTypeID(cf: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: Ref) -> isize;
    fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
    fn CFDictionaryCreate(
        alloc: Ref,
        keys: *const Ref,
        values: *const Ref,
        n: isize,
        key_cb: *const u8,
        value_cb: *const u8,
    ) -> Ref;
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFNumberGetValue(n: Ref, kind: isize, out: *mut c_void) -> u8;
    fn CFDataCreateWithBytesNoCopy(alloc: Ref, bytes: *const u8, len: isize, free: Ref) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(
        alloc: Ref,
        bytes: *const u8,
        len: isize,
        is_dir: u8,
    ) -> Ref;
    fn CFStringCreateWithBytes(alloc: Ref, b: *const u8, len: isize, enc: u32, ext: u8) -> Ref;
    fn CFURLGetFileSystemRepresentation(url: Ref, absolute: u8, buf: *mut u8, len: isize) -> u8;
    fn CFDictionaryCreateMutableCopy(alloc: Ref, cap: isize, d: Ref) -> Ref;
    fn CFDictionaryRemoveValue(d: Ref, key: Ref);
    fn CFStringGetCString(s: Ref, buf: *mut u8, len: isize, enc: u32) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyColorSpace(display: u32) -> Ref;
    static kCGColorSpaceDisplayP3: Ref;
    static kCGColorSpaceSRGB: Ref;
    fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
    fn CGBitmapContextCreateImage(ctx: Ref) -> Ref;
    fn CGColorSpaceCreateDeviceRGB() -> Ref;
    fn CGColorSpaceGetModel(space: Ref) -> i32;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        w: usize,
        h: usize,
        bits: usize,
        row: usize,
        space: Ref,
        info: u32,
    ) -> Ref;
    fn CGContextDrawImage(ctx: Ref, rect: CGRect, image: Ref);
    fn CGContextSetInterpolationQuality(ctx: Ref, q: i32);
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageGetAlphaInfo(image: Ref) -> u32;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageSourceThumbnailMaxPixelSize: Ref;
    static kCGImageSourceCreateThumbnailFromImageAlways: Ref;
    static kCGImageSourceCreateThumbnailWithTransform: Ref;
    static kCGImageSourceShouldCache: Ref;
    static kCGImagePropertyPixelWidth: Ref;
    static kCGImagePropertyPixelHeight: Ref;
    static kCGImagePropertyOrientation: Ref;
    static kCGImagePropertyExifDictionary: Ref;
    static kCGImagePropertyTIFFDictionary: Ref;
    static kCGImagePropertyExifFNumber: Ref;
    static kCGImagePropertyExifExposureTime: Ref;
    static kCGImagePropertyExifISOSpeedRatings: Ref;
    static kCGImagePropertyExifFocalLength: Ref;
    static kCGImagePropertyExifLensModel: Ref;
    static kCGImagePropertyExifDateTimeOriginal: Ref;
    static kCGImagePropertyTIFFModel: Ref;
    static kCGImagePropertyTIFFOrientation: Ref;
    static kCGImagePropertyGPSDictionary: Ref;
    static kCGImagePropertyGPSLatitude: Ref;
    static kCGImagePropertyGPSLatitudeRef: Ref;
    static kCGImagePropertyGPSLongitude: Ref;
    static kCGImagePropertyGPSLongitudeRef: Ref;
    static kCGImagePropertyExifPixelXDimension: Ref;
    static kCGImagePropertyExifPixelYDimension: Ref;
    static kCGImageDestinationLossyCompressionQuality: Ref;
    static kCGImageSourceTypeIdentifierHint: Ref;
    fn CGImageSourceCreateWithURL(url: Ref, opts: Ref) -> Ref;
    fn CGImageSourceCreateWithData(data: Ref, opts: Ref) -> Ref;
    fn CGImageSourceCreateThumbnailAtIndex(src: Ref, i: usize, opts: Ref) -> Ref;
    fn CGImageSourceCopyPropertiesAtIndex(src: Ref, i: usize, opts: Ref) -> Ref;
    fn CGImageDestinationCreateWithURL(url: Ref, kind: Ref, count: usize, opts: Ref) -> Ref;
    fn CGImageDestinationAddImage(dst: Ref, image: Ref, props: Ref);
    fn CGImageDestinationFinalize(dst: Ref) -> bool;
}

const UTF8: u32 = 0x0800_0100;
const INT32: isize = 3;
const FLOAT64: isize = 13;

/// An owned CoreFoundation object; releases itself.
struct Owned(Ref);

impl Owned {
    fn new(r: Ref) -> Option<Self> {
        // Not `then_some`: it would create and release the object even for null, which crashes the program.
        if r.is_null() { None } else { Some(Self(r)) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the constructor lets in only non-null objects that we own.
        unsafe { CFRelease(self.0) }
    }
}

// SAFETY: CGImage and CFData are immutable and their reference count is atomic.
unsafe impl Send for Owned {}

/// The display's color space: pixels are converted into it, the window does not adjust them further.
struct Space(Ref);
// SAFETY: CGColorSpace is immutable and safe across threads.
unsafe impl Send for Space {}
unsafe impl Sync for Space {}

fn display_space() -> Ref {
    static SPACE: OnceLock<Space> = OnceLock::new();
    SPACE
        .get_or_init(|| unsafe {
            let s = CGDisplayCopyColorSpace(CGMainDisplayID());
            // Model 1 = RGB; any other would not be suitable for drawing.
            if !s.is_null() && CGColorSpaceGetModel(s) == 1 {
                Space(s)
            } else {
                Space(CGColorSpaceCreateDeviceRGB())
            }
        })
        .0
}

fn dict(pairs: &[(Ref, Ref)]) -> Option<Owned> {
    let keys: Vec<Ref> = pairs.iter().map(|p| p.0).collect();
    let vals: Vec<Ref> = pairs.iter().map(|p| p.1).collect();
    unsafe {
        Owned::new(CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            vals.as_ptr(),
            pairs.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))
    }
}

fn url(path: &Path) -> Option<Owned> {
    let b = path.as_os_str().as_bytes();
    unsafe {
        Owned::new(CFURLCreateFromFileSystemRepresentation(
            null(),
            b.as_ptr(),
            b.len() as isize,
            0,
        ))
    }
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kUTTagClassFilenameExtension: Ref;
    fn UTTypeCreatePreferredIdentifierForTag(class: Ref, tag: Ref, conforms: Ref) -> Ref;
    fn LSCopyDefaultRoleHandlerForContentType(kind: Ref, role: u32) -> Ref;
    fn LSCopyApplicationURLsForURL(url: Ref, role: u32) -> Ref;
    fn LSSetDefaultRoleHandlerForContentType(kind: Ref, role: u32, bundle: Ref) -> i32;
}

const ALL_ROLES: u32 = u32::MAX;

fn cf_string(s: &str) -> Option<Owned> {
    unsafe { Owned::new(CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, UTF8, 0)) }
}

fn plain(s: &Owned) -> Option<String> {
    let mut buf = [0u8; 512];
    // SAFETY: `s` is a valid CFString, the length matches the array.
    if unsafe { CFStringGetCString(s.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) } == 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0)?;
    String::from_utf8(buf[..end].to_vec()).ok()
}

pub fn type_name(ext: &str) -> Option<String> {
    plain(&type_of(ext)?)
}

/// Which application opens the given file type.
pub fn opener(kind: &str) -> Option<String> {
    let k = cf_string(kind)?;
    plain(&unsafe { Owned::new(LSCopyDefaultRoleHandlerForContentType(k.0, ALL_ROLES)) }?)
}

pub fn set_opener(kind: &str, bundle: &str) -> bool {
    let (Some(k), Some(b)) = (cf_string(kind), cf_string(bundle)) else { return false };
    unsafe { LSSetDefaultRoleHandlerForContentType(k.0, ALL_ROLES, b.0) == 0 }
}

/// The system's file type identifier for an extension.
fn type_of(ext: &str) -> Option<Owned> {
    unsafe {
        let tag = CFStringCreateWithBytes(null(), ext.as_ptr(), ext.len() as isize, UTF8, 0);
        let tag = Owned::new(tag)?;
        let class = kUTTagClassFilenameExtension;
        Owned::new(UTTypeCreatePreferredIdentifierForTag(class, tag.0, null()))
    }
}

/// An open image. `'a` keeps alive the memory being read from.
pub struct Source<'a> {
    src: Owned,
    _data: Option<Owned>,
    _life: std::marker::PhantomData<&'a [u8]>,
}

impl<'a> Source<'a> {
    pub fn from_path(path: &Path) -> Option<Source<'static>> {
        let u = url(path)?;
        let src = unsafe { Owned::new(CGImageSourceCreateWithURL(u.0, null()))? };
        Some(Source { src, _data: None, _life: std::marker::PhantomData })
    }

    /// `ext` is a RAW file's extension: from bare data the system could take it for a plain TIFF.
    pub fn from_bytes(bytes: &'a [u8], ext: Option<&str>) -> Option<Source<'a>> {
        unsafe {
            let hint = ext.and_then(type_of);
            let opts = hint.as_ref().and_then(|h| dict(&[(kCGImageSourceTypeIdentifierHint, h.0)]));
            let data = Owned::new(CFDataCreateWithBytesNoCopy(
                null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                kCFAllocatorNull,
            ))?;
            let src = Owned::new(CGImageSourceCreateWithData(data.0, opts.as_ref().map_or(null(), |o| o.0)))?;
            Some(Source { src, _data: Some(data), _life: std::marker::PhantomData })
        }
    }

    /// The image downscaled so that the longer side is at most `max_px`, already correctly rotated.
    pub fn thumbnail(&self, max_px: u32) -> Option<Picture<'a>> {
        unsafe {
            let n = max_px as i32;
            let size = Owned::new(CFNumberCreate(null(), INT32, (&raw const n).cast()))?;
            let opts = dict(&[
                (kCGImageSourceCreateThumbnailFromImageAlways, kCFBooleanTrue),
                (kCGImageSourceCreateThumbnailWithTransform, kCFBooleanTrue),
                (kCGImageSourceShouldCache, kCFBooleanFalse),
                (kCGImageSourceThumbnailMaxPixelSize, size.0),
            ])?;
            let img = Owned::new(CGImageSourceCreateThumbnailAtIndex(self.src.0, 0, opts.0))?;
            Some(Picture { img, _life: std::marker::PhantomData })
        }
    }

    pub fn info(&self) -> Info {
        let mut out = Info::default();
        unsafe {
            let Some(p) = Owned::new(CGImageSourceCopyPropertiesAtIndex(self.src.0, 0, null()))
            else {
                return out;
            };
            let w = number(p.0, kCGImagePropertyPixelWidth).unwrap_or(0.0) as u32;
            let h = number(p.0, kCGImagePropertyPixelHeight).unwrap_or(0.0) as u32;
            out.orientation = number(p.0, kCGImagePropertyOrientation).unwrap_or(1.0) as u16;
            out.size = if out.orientation >= 5 { [h, w] } else { [w, h] };
            let exif = CFDictionaryGetValue(p.0, kCGImagePropertyExifDictionary);
            if !exif.is_null() {
                out.aperture = number(exif, kCGImagePropertyExifFNumber);
                out.exposure = number(exif, kCGImagePropertyExifExposureTime);
                out.focal = number(exif, kCGImagePropertyExifFocalLength);
                out.lens = string(exif, kCGImagePropertyExifLensModel);
                out.taken = string(exif, kCGImagePropertyExifDateTimeOriginal);
                let iso = CFDictionaryGetValue(exif, kCGImagePropertyExifISOSpeedRatings);
                if !iso.is_null()
                    && CFGetTypeID(iso) == CFArrayGetTypeID()
                    && CFArrayGetCount(iso) > 0
                {
                    out.iso = as_number(CFArrayGetValueAtIndex(iso, 0));
                }
            }
            let gps = CFDictionaryGetValue(p.0, kCGImagePropertyGPSDictionary);
            if !gps.is_null() {
                let at = |v: Ref, side: Ref, minus: &str| {
                    let v = number(gps, v)?;
                    Some(if string(gps, side).as_deref() == Some(minus) { -v } else { v } as f32)
                };
                let lat = at(kCGImagePropertyGPSLatitude, kCGImagePropertyGPSLatitudeRef, "S");
                let lon = at(kCGImagePropertyGPSLongitude, kCGImagePropertyGPSLongitudeRef, "W");
                out.place = lat.zip(lon).map(|(a, b)| [a, b]).filter(|p| *p != [0.0; 2]);
            }
            let tiff = CFDictionaryGetValue(p.0, kCGImagePropertyTIFFDictionary);
            if !tiff.is_null() {
                out.camera = string(tiff, kCGImagePropertyTIFFModel);
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub size: [u32; 2],
    pub orientation: u16,
    pub camera: Option<String>,
    pub lens: Option<String>,
    pub taken: Option<String>,
    pub aperture: Option<f64>,
    pub exposure: Option<f64>,
    pub iso: Option<f64>,
    pub focal: Option<f64>,
    /// Latitude and longitude in degrees.
    pub place: Option<[f32; 2]>,
    /// Length of a video.
    pub seconds: Option<f64>,
}

unsafe fn as_number(v: Ref) -> Option<f64> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0f64;
        (CFNumberGetValue(v, FLOAT64, (&raw mut out).cast()) != 0).then_some(out)
    }
}

unsafe fn number(d: Ref, key: Ref) -> Option<f64> {
    unsafe { as_number(CFDictionaryGetValue(d, key)) }
}

unsafe fn string(d: Ref, key: Ref) -> Option<String> {
    unsafe {
        let v = CFDictionaryGetValue(d, key);
        if v.is_null() || CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0u8; 256];
        if CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as isize, UTF8) == 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0)?;
        let s = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
}

/// A decoded system image.
pub struct Picture<'a> {
    img: Owned,
    _life: std::marker::PhantomData<&'a [u8]>,
}

impl Picture<'static> {
    /// Takes over an image from another part of the system.
    pub fn owned(img: *const c_void) -> Option<Self> {
        Some(Picture { img: Owned::new(img)?, _life: std::marker::PhantomData })
    }
}

impl Picture<'_> {
    pub fn size(&self) -> [usize; 2] {
        unsafe { [CGImageGetWidth(self.img.0), CGImageGetHeight(self.img.0)] }
    }

    pub fn has_alpha(&self) -> bool {
        // 0 = none, 5 and 6 = the channel is skipped.
        !matches!(unsafe { CGImageGetAlphaInfo(self.img.0) }, 0 | 5 | 6)
    }

    /// Pixels in display colors, optionally also downscaled to `max_px`.
    pub fn pixels(&self, max_px: Option<u32>) -> Option<Pixels> {
        self.pixels_in(max_px, display_space())
    }

    pub fn pixels_p3(&self) -> Option<Pixels> {
        let p3 = unsafe { Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3)) }?;
        self.pixels_in(None, p3.0)
    }

    fn pixels_in(&self, max_px: Option<u32>, space: Ref) -> Option<Pixels> {
        let [w, h] = self.size();
        if w == 0 || h == 0 {
            return None;
        }
        let (mut dw, mut dh) = (w, h);
        if let Some(m) = max_px {
            let k = m as f64 / w.max(h) as f64;
            if k < 1.0 {
                dw = ((w as f64 * k).round() as usize).max(1);
                dh = ((h as f64 * k).round() as usize).max(1);
            }
        }
        let mut px = vec![Color32::TRANSPARENT; dw.checked_mul(dh)?];
        unsafe {
            // 1 = alpha last, premultiplied: exactly the byte order of Color32.
            let ctx = Owned::new(CGBitmapContextCreate(
                px.as_mut_ptr().cast(),
                dw,
                dh,
                8,
                dw * 4,
                space,
                1,
            ))?;
            CGContextSetInterpolationQuality(ctx.0, if dw < w { 2 } else { 1 });
            let r = CGRect { x: 0.0, y: 0.0, w: dw as f64, h: dh as f64 };
            CGContextDrawImage(ctx.0, r, self.img.0);
        }
        Some(Pixels { size: [dw, dh], px })
    }

    /// `orientation` is the EXIF tag; the image is rotated by it only when read.
    pub fn save_jpeg(&self, path: &Path, quality: f64, orientation: u16) -> bool {
        unsafe {
            let Some(u) = url(path) else { return false };
            let kind = b"public.jpeg";
            let Some(kind) = Owned::new(CFStringCreateWithBytes(
                null(),
                kind.as_ptr(),
                kind.len() as isize,
                UTF8,
                0,
            )) else {
                return false;
            };
            let Some(dst) =
                Owned::new(CGImageDestinationCreateWithURL(u.0, kind.0, 1, null()))
            else {
                return false;
            };
            let Some(q) = Owned::new(CFNumberCreate(null(), FLOAT64, (&raw const quality).cast()))
            else {
                return false;
            };
            let turn = orientation as i32;
            let Some(turn) = Owned::new(CFNumberCreate(null(), INT32, (&raw const turn).cast()))
            else {
                return false;
            };
            let Some(props) = dict(&[
                (kCGImageDestinationLossyCompressionQuality, q.0),
                (kCGImagePropertyOrientation, turn.0),
            ]) else {
                return false;
            };
            CGImageDestinationAddImage(dst.0, self.img.0, props.0);
            CGImageDestinationFinalize(dst.0)
        }
    }
}

/// How a finished copy is written.
#[derive(Clone, Copy)]
pub struct Way {
    /// Type of the file as macOS names it.
    pub kind: &'static str,
    pub quality: f64,
    /// Colors for programs that do not know Display P3.
    pub srgb: bool,
    /// Shooting data from the original photo and also the place where it was taken.
    pub data: bool,
    pub place: bool,
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vImageScale_ARGB8888(src: *const Buffer, dst: *const Buffer, tmp: *mut c_void, flags: u32) -> isize;
}

#[repr(C)]
struct Buffer {
    data: *mut c_void,
    h: usize,
    w: usize,
    row: usize,
}

/// Careful reduction to `size`; nothing gets jagged.
pub fn resized(p: &Pixels, [w, h]: [usize; 2]) -> Option<Pixels> {
    let mut px = vec![Color32::TRANSPARENT; w.checked_mul(h)?];
    let [pw, ph] = p.size;
    if w == 0 || h == 0 || p.px.len() != pw * ph {
        return None;
    }
    let from = Buffer { data: p.px.as_ptr().cast_mut().cast(), h: ph, w: pw, row: pw * 4 };
    let to = Buffer { data: px.as_mut_ptr().cast(), h, w, row: w * 4 };
    // SAFETY: both buffers have exactly the stated dimensions; the source is only read. 32 = high quality.
    let bad = unsafe { vImageScale_ARGB8888(&from, &to, std::ptr::null_mut(), 32) };
    (bad == 0).then_some(Pixels { size: [w, h], px })
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontAttributeName: Ref;
    static kCTForegroundColorAttributeName: Ref;
    fn CTFontCreateWithName(name: Ref, size: f64, matrix: Ref) -> Ref;
    fn CTLineCreateWithAttributedString(s: Ref) -> Ref;
    fn CTLineGetTypographicBounds(line: Ref, up: *mut f64, down: *mut f64, gap: *mut f64) -> f64;
    fn CTLineDraw(line: Ref, ctx: Ref);
}

unsafe extern "C" {
    fn CFAttributedStringCreate(alloc: Ref, s: Ref, attrs: Ref) -> Ref;
    fn CGColorCreateSRGB(r: f64, g: f64, b: f64, a: f64) -> Ref;
    fn CGContextSetTextPosition(ctx: Ref, x: f64, y: f64);
    fn CGContextSetShadowWithColor(ctx: Ref, offset: CGSize, blur: f64, color: Ref);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    w: f64,
    h: f64,
}

/// Writes a line of text into the picture. `at` is the place from the left and from the bottom (0 to 1), `size`
/// the height of letters as a part of the longer side.
pub fn write_text(p: &mut Pixels, text: &str, at: [f32; 2], size: f32, strength: f32) -> bool {
    let [w, h] = p.size;
    let long = w.max(h) as f64;
    let (height, strength) = (size as f64 * long, strength as f64);
    let mut draw = || unsafe {
        let space = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3))?;
        let ctx = Owned::new(CGBitmapContextCreate(p.px.as_mut_ptr().cast(), w, h, 8, w * 4, space.0, 5))?;
        let name = cf_string("HelveticaNeue-Medium")?;
        let white = Owned::new(CGColorCreateSRGB(1.0, 1.0, 1.0, strength))?;
        let black = Owned::new(CGColorCreateSRGB(0.0, 0.0, 0.0, strength * 0.6))?;
        let words = cf_string(text)?;
        let line = |height: f64| {
            let font = Owned::new(CTFontCreateWithName(name.0, height, null()))?;
            let look = dict(&[(kCTFontAttributeName, font.0), (kCTForegroundColorAttributeName, white.0)])?;
            let text = Owned::new(CFAttributedStringCreate(null(), words.0, look.0))?;
            let line = Owned::new(CTLineCreateWithAttributedString(text.0))?;
            let (mut up, mut down, mut gap) = (0.0, 0.0, 0.0);
            let wide = CTLineGetTypographicBounds(line.0, &mut up, &mut down, &mut gap);
            Some((line, wide, up, down))
        };
        let edge = long * 0.018;
        let room = (w as f64 - 2.0 * edge).max(1.0);
        let mut made = line(height)?;
        if made.1 > room {
            // A long text gets smaller so that it is whole.
            made = line(height * room / made.1)?;
        }
        let (line, wide, up, down) = made;
        let x = edge + (room - wide).max(0.0) * at[0] as f64;
        let y = edge + down + (h as f64 - 2.0 * edge - up - down).max(0.0) * at[1] as f64;
        CGContextSetShadowWithColor(ctx.0, CGSize { w: 0.0, h: -height * 0.03 }, height * 0.18, black.0);
        CGContextSetTextPosition(ctx.0, x, y);
        CTLineDraw(line.0, ctx.0);
        Some(())
    };
    draw().is_some()
}

/// Saves pixels (Display P3) as a JPEG with the shooting data from the original photo.
#[cfg(test)]
pub fn save_edited(px: &Pixels, source: &Path, to: &Path) -> bool {
    save_as(px, source, to, &Way { kind: "public.jpeg", quality: 0.93, srgb: false, data: true, place: true })
}

pub fn save_as(px: &Pixels, source: &Path, to: &Path, way: &Way) -> bool {
    let make = || unsafe {
        let [w, h] = px.size;
        let space = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3))?;
        // 5 = the fourth byte is skipped. The memory is only read, the image makes its own copy.
        let data = px.px.as_ptr().cast_mut().cast();
        let ctx = Owned::new(CGBitmapContextCreate(data, w, h, 8, w * 4, space.0, 5))?;
        let mut img = Owned::new(CGBitmapContextCreateImage(ctx.0))?;
        if way.srgb {
            let space = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
            let ctx = Owned::new(CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, space.0, 5))?;
            CGContextDrawImage(ctx.0, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, img.0);
            img = Owned::new(CGBitmapContextCreateImage(ctx.0))?;
        }
        let kind = cf_string(way.kind)?;
        let u = url(to)?;
        let dst = Owned::new(CGImageDestinationCreateWithURL(u.0, kind.0, 1, null()))?;
        let quality = way.quality;
        let q = Owned::new(CFNumberCreate(null(), FLOAT64, (&raw const quality).cast()))?;
        let one = 1i32;
        let one = Owned::new(CFNumberCreate(null(), INT32, (&raw const one).cast()))?;
        let mut pairs = vec![
            (kCGImageDestinationLossyCompressionQuality, q.0),
            (kCGImagePropertyOrientation, one.0),
        ];
        let old = Source::from_path(source)
            .filter(|_| way.data)
            .and_then(|s| Owned::new(CGImageSourceCopyPropertiesAtIndex(s.src.0, 0, null())));
        let mut kept = Vec::new();
        if let Some(old) = &old {
            // Dimensions and orientation no longer apply, the other data does.
            for (part, stale) in [
                (kCGImagePropertyExifDictionary, &[kCGImagePropertyExifPixelXDimension, kCGImagePropertyExifPixelYDimension][..]),
                (kCGImagePropertyTIFFDictionary, &[kCGImagePropertyTIFFOrientation][..]),
                (kCGImagePropertyGPSDictionary, &[][..]),
            ] {
                if part == kCGImagePropertyGPSDictionary && !way.place {
                    continue;
                }
                let d = CFDictionaryGetValue(old.0, part);
                if d.is_null() {
                    continue;
                }
                if let Some(copy) = Owned::new(CFDictionaryCreateMutableCopy(null(), 0, d)) {
                    stale.iter().for_each(|k| CFDictionaryRemoveValue(copy.0, *k));
                    pairs.push((part, copy.0));
                    kept.push(copy);
                }
            }
        }
        let props = dict(&pairs)?;
        CGImageDestinationAddImage(dst.0, img.0, props.0);
        Some(CGImageDestinationFinalize(dst.0))
    };
    make().unwrap_or(false)
}

#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {
    static kCIFormatRGBA8: i32;
    static kCIContextCacheIntermediates: Ref;
    static kCIContextPriorityRequestLow: Ref;
}

// SAFETY: the same layout as CGRect in CoreGraphics (origin and size, four f64).
unsafe impl objc2::Encode for CGRect {
    const ENCODING: objc2::Encoding = {
        use objc2::Encoding::{Double, Struct};
        Struct("CGRect", &[Struct("CGPoint", &[Double, Double]), Struct("CGSize", &[Double, Double])])
    };
}

/// Where the RAW to develop is.
pub enum Raw<'a> {
    File(&'a Path),
    Bytes(&'a [u8], &'a str),
}

/// Develops a RAW on the graphics card straight at the reduced size, already rotated and in display colors.
/// Several times less memory and about half the time compared with `Source::thumbnail`, the image is
/// the same. `None` means the system cannot do it this way and `Source` has to be used.
pub fn develop(raw: Raw, max_px: u32) -> Option<Pixels> {
    develop_as(raw, max_px, false, display_space())
}

/// The way of developing since macOS 27: learned models do the demosaicing and the noise. More real detail and
/// no color blotches, but about five times slower, so it is only for zoomed editing and finished copies.
const LEARNED: &str = "9";

/// Slow and fine developing; `None` when this macOS or this camera does not have it.
pub fn develop_finely(raw: Raw, max_px: u32, p3: bool) -> Option<Pixels> {
    if !p3 {
        return develop_as(raw, max_px, true, display_space());
    }
    let space = unsafe { Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3)) }?;
    develop_as(raw, max_px, true, space.0)
}

fn develop_as(raw: Raw, max_px: u32, finely: bool, space: Ref) -> Option<Pixels> {
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{class, msg_send};
    struct Context(*mut AnyObject);
    // SAFETY: CIContext is documented as immutable and safe across threads.
    unsafe impl Send for Context {}
    unsafe impl Sync for Context {}
    static CONTEXT: OnceLock<Context> = OnceLock::new();

    let class = AnyClass::get(c"CIRAWFilter")?;
    // SAFETY: CFURL, CFData and CFString are also NSURL, NSData and NSString; the data outlives the filter
    // and the image, which are both released together with the pool.
    objc2::rc::autoreleasepool(|_| unsafe {
        let (_u, _data, _kind);
        let f: *mut AnyObject = match raw {
            Raw::File(p) => {
                _u = url(p)?;
                msg_send![class, filterWithImageURL: _u.0.cast::<AnyObject>()]
            }
            Raw::Bytes(b, ext) => {
                _kind = type_of(ext)?;
                _data = Owned::new(CFDataCreateWithBytesNoCopy(null(), b.as_ptr(), b.len() as isize, kCFAllocatorNull))?;
                msg_send![class, filterWithImageData: _data.0.cast::<AnyObject>(), identifierHint: _kind.0.cast::<AnyObject>()]
            }
        };
        if f.is_null() {
            return None;
        }
        if finely {
            let v = cf_string(LEARNED)?;
            let v = v.0.cast::<AnyObject>();
            let all: *mut AnyObject = msg_send![f, supportedDecoderVersions];
            let has: bool = !all.is_null() && msg_send![all, containsObject: v];
            if !has {
                return None;
            }
            let _: () = msg_send![f, setDecoderVersion: v];
        }
        let whole: *mut AnyObject = msg_send![f, outputImage];
        if whole.is_null() {
            return None;
        }
        let r: CGRect = msg_send![whole, extent];
        let long = r.w.max(r.h);
        if !(1.0..100_000.0).contains(&long) {
            return None;
        }
        let k = max_px as f64 / long;
        let image = if k < 1.0 {
            let _: () = msg_send![f, setScaleFactor: k as f32];
            msg_send![f, outputImage]
        } else {
            whole
        };
        if image.is_null() {
            return None;
        }
        // Only whole pixels: a partly covered edge would be see-through.
        let r: CGRect = msg_send![image, extent];
        let (x, y) = ((r.x - 0.01).ceil(), (r.y - 0.01).ceil());
        let (w, h) = ((r.x + r.w + 0.01).floor() - x, (r.y + r.h + 0.01).floor() - y);
        if !(1.0..100_000.0).contains(&w) || !(1.0..100_000.0).contains(&h) {
            return None;
        }
        let ctx = CONTEXT.get_or_init(|| {
            let opts: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
            // Every photo is developed just once, and drawing the window goes first, otherwise it stutters.
            for (key, on) in [(kCIContextCacheIntermediates, false), (kCIContextPriorityRequestLow, true)] {
                let v: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: on];
                let _: () = msg_send![opts, setObject: v, forKey: key.cast::<AnyObject>()];
            }
            let c: *mut AnyObject = msg_send![class!(CIContext), contextWithOptions: opts];
            Context(if c.is_null() { c } else { msg_send![c, retain] })
        });
        if ctx.0.is_null() {
            return None;
        }
        let size = [w as usize, h as usize];
        let mut px = vec![Color32::TRANSPARENT; size[0].checked_mul(size[1])?];
        let _: () = msg_send![
            ctx.0,
            render: image,
            toBitmap: px.as_mut_ptr().cast::<c_void>(),
            rowBytes: (size[0] * 4) as isize,
            bounds: CGRect { x, y, w, h },
            format: kCIFormatRGBA8,
            colorSpace: space.cast_mut()
        ];
        // When rendering fails the system only logs it and leaves the memory as it was.
        if !px.iter().step_by(px.len() / 64 + 1).any(|c| c.a() > 0) {
            return None;
        }
        whole_edges(size, &mut px);
        Some(Pixels { size, px })
    })
}

/// At a reduced size the system sometimes blends the outermost row with black. Such a row, dark all along
/// against its neighbor, is replaced by the neighbor.
fn whole_edges([w, h]: [usize; 2], px: &mut [Color32]) {
    if w < 3 || h < 3 {
        return;
    }
    for (n, at, step, inside) in [(w, 0, 1, w as isize), (w, (h - 1) * w, 1, -(w as isize)), (h, 0, w, 1), (h, w - 1, w, -1)] {
        let next = |i: usize| i.wrapping_add_signed(inside);
        let sum = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        let (mut dark, mut all) = (0, 0);
        for i in (0..n).map(|k| at + k * step) {
            let (a, b) = (sum(px[i]), sum(px[next(i)]));
            // In black places there is nothing to compare.
            if b > 24 {
                all += 1;
                dark += u32::from(a * 100 < b * 96);
            }
        }
        if all * 4 > n as u32 && dark * 20 > all * 19 {
            (0..n).map(|k| at + k * step).for_each(|i| px[i] = px[next(i)]);
        }
    }
}

/// Light temperature and tint the camera shot the RAW with. The start of the file is enough.
pub fn as_shot(head: &[u8], ext: &str) -> Option<[f32; 2]> {
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::msg_send;
    let class = AnyClass::get(c"CIRAWFilter")?;
    let kind = type_of(ext)?;
    // SAFETY: CFData and CFString are also NSData and NSString; the data outlives the filter.
    objc2::rc::autoreleasepool(|_| unsafe {
        let data = Owned::new(CFDataCreateWithBytesNoCopy(null(), head.as_ptr(), head.len() as isize, kCFAllocatorNull))?;
        let f: *mut AnyObject = msg_send![class, filterWithImageData: data.0.cast::<AnyObject>(), identifierHint: kind.0.cast::<AnyObject>()];
        if f.is_null() {
            return None;
        }
        let k: f32 = msg_send![f, neutralTemperature];
        let t: f32 = msg_send![f, neutralTint];
        ((1500.0..60_000.0).contains(&k) && t.abs() <= 300.0).then_some([k, t])
    })
}

/// Applications that can open the file, except this one.
pub fn openers(path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let list = url(path).and_then(|u| unsafe { Owned::new(LSCopyApplicationURLsForURL(u.0, ALL_ROLES)) });
    let Some(list) = list else { return out };
    unsafe {
        for i in 0..CFArrayGetCount(list.0) {
            let mut buf = [0u8; 1024];
            let u = CFArrayGetValueAtIndex(list.0, i);
            if CFURLGetFileSystemRepresentation(u, 1, buf.as_mut_ptr(), buf.len() as isize) != 0 {
                let end = buf.iter().position(|b| *b == 0).unwrap_or(0);
                out.push(std::ffi::OsStr::from_bytes(&buf[..end]).into());
            }
        }
    }
    // The same application is often on the disk more than once; once is enough.
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| p.file_name().is_some_and(|n| n != "Blesk.app" && seen.insert(n.to_owned())));
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out
}

pub fn copy_files(paths: &[PathBuf]) -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let urls: Vec<_> = paths.iter().filter_map(|p| url(p)).collect();
    if urls.is_empty() {
        return false;
    }
    // SAFETY: CFURL is also an NSURL; called from the main thread.
    unsafe {
        let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let list: *mut AnyObject = msg_send![class!(NSMutableArray), array];
        for u in &urls {
            let _: () = msg_send![list, addObject: u.0.cast::<AnyObject>()];
        }
        let _: isize = msg_send![board, clearContents];
        msg_send![board, writeObjects: list]
    }
}

/// Moves a file to the Trash and says where it lies there. Never deletes it permanently;
/// `None` means that the file stayed where it was.
pub fn trash(path: &Path) -> Option<Option<PathBuf>> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let u = url(path)?;
    // SAFETY: the default NSFileManager may be used from any thread.
    objc2::rc::autoreleasepool(|_| unsafe {
        let files: *mut AnyObject = msg_send![class!(NSFileManager), defaultManager];
        let none = std::ptr::null_mut::<*mut AnyObject>();
        let mut to: *mut AnyObject = std::ptr::null_mut();
        let ok: bool = msg_send![files, trashItemAtURL: u.0.cast::<AnyObject>(), resultingItemURL: &raw mut to, error: none];
        if !ok {
            return None;
        }
        if to.is_null() {
            return Some(None);
        }
        let p: *const std::ffi::c_char = msg_send![to, fileSystemRepresentation];
        let text = (!p.is_null()).then(|| std::ffi::CStr::from_ptr(p).to_bytes());
        Some(text.map(|b| std::ffi::OsStr::from_bytes(b).into()))
    })
}

/// A mask of an object in the photo: size and which points belong to it.
pub struct Object {
    pub size: [usize; 2],
    pub on: Vec<bool>,
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferLockBaseAddress(b: *const CvBuffer, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(b: *const CvBuffer, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(b: *const CvBuffer) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(b: *const CvBuffer) -> usize;
    fn CVPixelBufferGetWidth(b: *const CvBuffer) -> usize;
    fn CVPixelBufferGetHeight(b: *const CvBuffer) -> usize;
    fn CVPixelBufferGetPixelFormatType(b: *const CvBuffer) -> u32;
    fn CVPixelBufferCreate(a: Ref, w: usize, h: usize, kind: u32, options: Ref, out: *mut *mut CvBuffer) -> i32;
}

unsafe extern "C" {
    fn CC_SHA256_Init(c: *mut Sha256) -> i32;
    fn CC_SHA256_Update(c: *mut Sha256, data: *const u8, len: u32) -> i32;
    fn CC_SHA256_Final(out: *mut u8, c: *mut Sha256) -> i32;
}

/// A running checksum; laid out the way the system wants it (`CC_SHA256_CTX`).
#[repr(C)]
pub struct Sha256 {
    count: [u32; 2],
    hash: [u32; 8],
    buf: [u32; 16],
}

impl Sha256 {
    pub fn new() -> Self {
        let mut s = Self { count: [0; 2], hash: [0; 8], buf: [0; 16] };
        // SAFETY: the structure has the size and layout of the system's one.
        unsafe { CC_SHA256_Init(&raw mut s) };
        s
    }

    pub fn add(&mut self, data: &[u8]) {
        for d in data.chunks(1 << 30) {
            // SAFETY: the length belongs to the slice.
            unsafe { CC_SHA256_Update(&raw mut *self, d.as_ptr(), d.len() as u32) };
        }
    }

    pub fn finish(mut self) -> String {
        let mut out = [0u8; 32];
        // SAFETY: the result has exactly 32 bytes.
        unsafe { CC_SHA256_Final(out.as_mut_ptr(), &raw mut self) };
        out.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[repr(C)]
struct CvBuffer([u8; 0]);

#[repr(C)]
struct CgImage([u8; 0]);

// SAFETY: these are the names the system uses for the two types in its methods.
unsafe impl objc2::RefEncode for CvBuffer {
    const ENCODING_REF: objc2::Encoding = objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CVBuffer", &[]));
}

// SAFETY: as above.
unsafe impl objc2::RefEncode for CgImage {
    const ENCODING_REF: objc2::Encoding = objc2::Encoding::Pointer(&objc2::Encoding::Struct("CGImage", &[]));
}

/// Values of a buffer with one number per point, from 0 to 255 or as stored.
///
/// # Safety
/// `b` must be a live pixel buffer.
unsafe fn plane(b: *const CvBuffer) -> Option<([usize; 2], Vec<f32>)> {
    // SAFETY: the buffer is locked while it is read and rows are read only within their length.
    unsafe {
        if b.is_null() || CVPixelBufferLockBaseAddress(b, 1) != 0 {
            return None;
        }
        let (w, h, row) = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b), CVPixelBufferGetBytesPerRow(b));
        let (from, kind) = (CVPixelBufferGetBaseAddress(b), CVPixelBufferGetPixelFormatType(b).to_be_bytes());
        let mut out = Vec::with_capacity(w * h);
        for y in 0..if from.is_null() { 0 } else { h } {
            let line = from.add(y * row);
            match &kind {
                b"L008" if row >= w => out.extend((0..w).map(|x| f32::from(*line.add(x)))),
                b"L00f" if row >= w * 4 => out.extend((0..w).map(|x| line.cast::<f32>().add(x).read_unaligned())),
                _ => break,
            }
        }
        CVPixelBufferUnlockBaseAddress(b, 1);
        (w > 0 && out.len() == w * h).then_some(([w, h], out))
    }
}

/// Asks the system what is in the picture. `take` gets the results and the handler they came from.
fn seen<T>(px: &Pixels, what: &std::ffi::CStr, take: impl FnOnce(*mut AnyObject, *mut AnyObject) -> Option<T>) -> Option<T> {
    seen_as(px, what, |_| {}, take)
}

/// `set` can change the request before it is performed.
fn seen_as<T>(
    px: &Pixels,
    what: &std::ffi::CStr,
    set: impl FnOnce(*mut AnyObject),
    take: impl FnOnce(*mut AnyObject, *mut AnyObject) -> Option<T>,
) -> Option<T> {
    use objc2::runtime::{AnyClass, Bool};
    use objc2::{class, msg_send};
    static LOADED: OnceLock<bool> = OnceLock::new();
    // Loaded only now, starting the app must not wait for it.
    let loaded = *LOADED.get_or_init(|| {
        // SAFETY: a system library, the text ends with zero.
        !unsafe { libc::dlopen(c"/System/Library/Frameworks/Vision.framework/Vision".as_ptr(), libc::RTLD_LAZY) }.is_null()
    });
    let kind = AnyClass::get(what).filter(|_| loaded)?;
    let handler = AnyClass::get(c"VNImageRequestHandler")?;
    // SAFETY: objects live until the end of the pool or in `Owned`; the results are copied out before that.
    objc2::rc::autoreleasepool(|_| unsafe {
        let [w, h] = px.size;
        let space = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3))?;
        let ctx = Owned::new(CGBitmapContextCreate(px.px.as_ptr().cast_mut().cast(), w, h, 8, w * 4, space.0, 5))?;
        let img = Owned::new(CGBitmapContextCreateImage(ctx.0))?;
        let none: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        let made: *mut AnyObject = msg_send![handler, alloc];
        let made: *mut AnyObject = msg_send![made, initWithCGImage: img.0.cast::<CgImage>(), options: none];
        let made = Owned::new(made.cast_const().cast())?;
        let handler = made.0.cast_mut().cast::<AnyObject>();
        let ask: *mut AnyObject = msg_send![kind, new];
        let ask = Owned::new(ask.cast_const().cast())?;
        set(ask.0.cast_mut().cast());
        let list: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: ask.0.cast::<AnyObject>()];
        let no_error: *mut *mut AnyObject = std::ptr::null_mut();
        let ok: Bool = msg_send![handler, performRequests: list, error: no_error];
        if !ok.as_bool() {
            return None;
        }
        let results: *mut AnyObject = msg_send![ask.0.cast::<AnyObject>(), results];
        if results.is_null() { None } else { take(results, handler) }
    })
}

/// The main number of the macOS version, 0 when it can't be found out.
pub fn system_version() -> u32 {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: writes at most `len` bytes and ends them with zero.
    let r = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    let text = std::ffi::CStr::from_bytes_until_nul(&buf).ok().and_then(|c| c.to_str().ok()).filter(|_| r == 0);
    text.and_then(|t| t.split('.').next()?.parse().ok()).unwrap_or(0)
}

/// This thread gives way to the window and to other programs.
pub fn give_way() {
    // SAFETY: only changes the priority of the current thread.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
}

/// Text of an object that can be asked for UTF-8.
///
/// # Safety
/// `s` is an NSString or null and lives during the call.
unsafe fn read_string(s: *mut AnyObject) -> Option<String> {
    let text: *const std::ffi::c_char = if s.is_null() { null() } else { unsafe { objc2::msg_send![s, UTF8String] } };
    (!text.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned())
}

/// Names of things the system is sure it sees, from the surest.
pub fn things(px: &Pixels) -> Option<Vec<String>> {
    use objc2::{msg_send, runtime::Bool};
    seen(px, c"VNClassifyImageRequest", |results, _| {
        let mut out = Vec::new();
        // SAFETY: an array of classifications, each with a name and a confidence.
        unsafe {
            let n: usize = msg_send![results, count];
            for i in 0..n {
                let one: *mut AnyObject = msg_send![results, objectAtIndex: i];
                let sure: Bool = msg_send![one, hasMinimumRecall: 0.01f32, forPrecision: 0.9f32];
                if sure.as_bool() {
                    let much: f32 = msg_send![one, confidence];
                    out.extend(read_string(msg_send![one, identifier]).map(|t| (much, t)));
                }
            }
        }
        out.sort_by(|a, b| b.0.total_cmp(&a.0));
        Some(out.into_iter().map(|x| x.1).collect())
    })
}

/// How good the picture looks to the system, from -1 to 1. Needs macOS 15.
pub fn beauty(px: &Pixels) -> Option<f32> {
    use objc2::{msg_send, runtime::Bool};
    seen(px, c"VNCalculateImageAestheticsScoresRequest", |results, _| {
        // SAFETY: an array with one observation.
        unsafe {
            let one: *mut AnyObject = msg_send![results, firstObject];
            if one.is_null() {
                return None;
            }
            // Receipts, papers and pictures of the screen are not nice photos, however sharp they are.
            let paper: Bool = msg_send![one, isUtility];
            let score: f32 = msg_send![one, overallScore];
            Some(if paper.as_bool() { -1.0 } else { score })
        }
    })
}

/// Lines of text written in the picture.
pub fn written(px: &Pixels) -> Option<Vec<String>> {
    use objc2::msg_send;
    seen(px, c"VNRecognizeTextRequest", |results, _| {
        let mut out = Vec::new();
        // SAFETY: an array of text observations, each with an array of candidates.
        unsafe {
            let n: usize = msg_send![results, count];
            for i in 0..n {
                let one: *mut AnyObject = msg_send![results, objectAtIndex: i];
                let best: *mut AnyObject = msg_send![one, topCandidates: 1usize];
                let best: *mut AnyObject = msg_send![best, firstObject];
                if best.is_null() {
                    continue;
                }
                let sure: f32 = msg_send![best, confidence];
                if sure >= 0.4 {
                    out.extend(read_string(msg_send![best, string]));
                }
            }
        }
        Some(out)
    })
}

/// How sure the system is that there is a sky in the picture. `None` when it can't tell.
pub fn sees_sky(px: &Pixels) -> Option<f32> {
    use objc2::msg_send;
    seen(px, c"VNClassifyImageRequest", |results, _| {
        let mut best = None;
        // SAFETY: an array of classifications, each with a name and a confidence.
        unsafe {
            let n: usize = msg_send![results, count];
            for i in 0..n {
                let one: *mut AnyObject = msg_send![results, objectAtIndex: i];
                let name: *mut AnyObject = msg_send![one, identifier];
                let text: *const std::ffi::c_char = msg_send![name, UTF8String];
                if text.is_null() {
                    continue;
                }
                if matches!(std::ffi::CStr::from_ptr(text).to_bytes(), b"sky" | b"blue_sky" | b"night_sky" | b"cloudy" | b"sunset_sunrise") {
                    let c: f32 = msg_send![one, confidence];
                    best = Some(c.max(best.unwrap_or(0.0)));
                }
            }
        }
        best
    })
}

/// A face: its box as fractions of the picture (left, top, right, bottom), and for each eye the box and how open it is
/// (height against width).
pub struct Face {
    pub area: [f32; 4],
    pub sure: f32,
    pub eyes: Vec<([f32; 4], f32)>,
}

/// Faces in the picture; `None` when the system can't look for them.
pub fn faces(px: &Pixels) -> Option<Vec<Face>> {
    use objc2::msg_send;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Spot {
        x: f64,
        y: f64,
    }
    let [w, h] = px.size.map(|n| n as f32);
    seen(px, c"VNDetectFaceLandmarksRequest", |results, _| {
        let mut out = Vec::new();
        // SAFETY: an array of face observations; the points are read before the results are released.
        unsafe {
            let n: usize = msg_send![results, count];
            for i in 0..n.min(60) {
                let one: *mut AnyObject = msg_send![results, objectAtIndex: i];
                let sure: f32 = msg_send![one, confidence];
                let b: CGRect = msg_send![one, boundingBox];
                let b = [b.x as f32, 1.0 - (b.y + b.h) as f32, (b.x + b.w) as f32, 1.0 - b.y as f32];
                let marks: *mut AnyObject = msg_send![one, landmarks];
                let mut eyes = Vec::new();
                if !marks.is_null() {
                    for left in [true, false] {
                        let part: *mut AnyObject = if left { msg_send![marks, leftEye] } else { msg_send![marks, rightEye] };
                        if part.is_null() {
                            continue;
                        }
                        let n: usize = msg_send![part, pointCount];
                        let at: *const c_void = msg_send![part, normalizedPoints];
                        if at.is_null() || !(4..=64).contains(&n) {
                            continue;
                        }
                        let p: Vec<[f32; 2]> = std::slice::from_raw_parts(at.cast::<Spot>(), n)
                            .iter()
                            .map(|p| [(b[0] + p.x as f32 * (b[2] - b[0])) * w, (b[3] - p.y as f32 * (b[3] - b[1])) * h])
                            .collect();
                        eyes.extend(eye(&p, [w, h]));
                    }
                }
                out.push(Face { area: b, sure, eyes });
            }
        }
        Some(out)
    })
}

/// Boxes of observations as fractions of the picture: left, top, right, bottom.
///
/// # Safety
/// `list` must be an array of observations with a box.
unsafe fn boxes(list: *mut AnyObject, sure: f32) -> Vec<[f32; 4]> {
    use objc2::msg_send;
    // SAFETY: see above; an empty array or nil has no items.
    unsafe {
        let n: usize = if list.is_null() { 0 } else { msg_send![list, count] };
        let one = |i: usize| {
            let one: *mut AnyObject = msg_send![list, objectAtIndex: i];
            let c: f32 = msg_send![one, confidence];
            let b: CGRect = msg_send![one, boundingBox];
            (c >= sure).then_some([b.x as f32, 1.0 - (b.y + b.h) as f32, (b.x + b.w) as f32, 1.0 - b.y as f32])
        };
        (0..n.min(60)).filter_map(one).collect()
    }
}

/// Whole figures of people.
pub fn people(px: &Pixels) -> Option<Vec<[f32; 4]>> {
    use objc2::msg_send;
    // SAFETY: the property exists since macOS 12; the results are observations with a box.
    let whole = |ask: *mut AnyObject| unsafe { msg_send![ask, setUpperBodyOnly: false] };
    seen_as(px, c"VNDetectHumanRectanglesRequest", whole, |r, _| Some(unsafe { boxes(r, 0.5) }))
}

/// Things that stand out in the picture, whatever they are.
pub fn objects(px: &Pixels) -> Option<Vec<[f32; 4]>> {
    use objc2::msg_send;
    seen(px, c"VNGenerateObjectnessBasedSaliencyImageRequest", |results, _| unsafe {
        // SAFETY: the first result is a saliency observation, its list may be nil.
        let first: *mut AnyObject = msg_send![results, firstObject];
        if first.is_null() {
            return None;
        }
        Some(boxes(msg_send![first, salientObjects], 0.0))
    })
}

/// How well each face came out, from 0 to 1, with its box; `None` when the system can't tell.
/// It counts whether the person looks into the camera with open eyes, the light and sharpness.
pub fn face_quality(px: &Pixels) -> Option<Vec<([f32; 4], f32)>> {
    use objc2::msg_send;
    seen(px, c"VNDetectFaceCaptureQualityRequest", |results, _| {
        let mut out = Vec::new();
        // SAFETY: an array of face observations; the quality is a number object or nothing.
        unsafe {
            let n: usize = msg_send![results, count];
            for i in 0..n.min(60) {
                let one: *mut AnyObject = msg_send![results, objectAtIndex: i];
                let quality: *mut AnyObject = msg_send![one, faceCaptureQuality];
                if quality.is_null() {
                    continue;
                }
                let q: f32 = msg_send![quality, floatValue];
                let b: CGRect = msg_send![one, boundingBox];
                out.push(([b.x as f32, 1.0 - (b.y + b.h) as f32, (b.x + b.w) as f32, 1.0 - b.y as f32], q));
            }
        }
        Some(out)
    })
}

/// The box around an eye and its height against its width, whichever way the head leans.
fn eye(p: &[[f32; 2]], size: [f32; 2]) -> Option<([f32; 4], f32)> {
    let far = |a: &[f32; 2], b: &[f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let ends = p.iter().flat_map(|a| p.iter().map(move |b| (a, b))).max_by(|x, y| far(x.0, x.1).total_cmp(&far(y.0, y.1)))?;
    let long = far(ends.0, ends.1);
    if long < 2.0 {
        return None;
    }
    let d = [(ends.1[0] - ends.0[0]) / long, (ends.1[1] - ends.0[1]) / long];
    let across = p.iter().map(|q| (q[1] - ends.0[1]) * d[0] - (q[0] - ends.0[0]) * d[1]);
    let (lo, hi) = across.fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
    let side = |k: usize| p.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q[k] / size[k]), b.max(q[k] / size[k])));
    let (x, y) = (side(0), side(1));
    Some(([x.0, y.0, x.1, y.1], (hi - lo) / long))
}

/// The object at a place given in fractions of the picture, found by the system (macOS 14 and newer).
/// Without a place it is everything that stands out from the background.
pub fn object_at(px: &Pixels, at: Option<[f32; 2]>) -> Option<Object> {
    use objc2::{class, msg_send};
    // SAFETY: the results live until the end of the call, the mask in `Owned`.
    seen(px, c"VNGenerateForegroundInstanceMaskRequest", |results, handler| unsafe {
        let first: *mut AnyObject = msg_send![results, firstObject];
        if first.is_null() {
            return None;
        }
        let set: *mut AnyObject = match at {
            None => msg_send![first, allInstances],
            Some(at) => {
                let all: *const CvBuffer = msg_send![first, instanceMask];
                let ([mw, mh], labels) = plane(all)?;
                let (cx, cy) = (at[0] * mw as f32, at[1] * mh as f32);
                // A click just beside a thin thing means that thing too.
                let far = mw.max(mh) as f32 * 0.015;
                let near = |i: usize| ((i % mw) as f32 + 0.5 - cx).hypot((i / mw) as f32 + 0.5 - cy);
                let hit = (0..labels.len()).filter(|i| labels[*i] > 0.0 && near(*i) <= far.max(1.0));
                let label = labels[hit.min_by(|a, b| near(*a).total_cmp(&near(*b)))?] as usize;
                msg_send![class!(NSIndexSet), indexSetWithIndex: label]
            }
        };
        let no_error: *mut *mut AnyObject = std::ptr::null_mut();
        let mask: *const CvBuffer =
            msg_send![first, generateScaledMaskForImageForInstances: set, fromRequestHandler: handler, error: no_error];
        let mask = Owned::new(mask.cast())?;
        let (size, v) = plane(mask.0.cast())?;
        Some(Object { size, on: v.into_iter().map(|v| v > 0.12).collect() })
    })
}

/// Core ML is loaded only when it is needed, starting the app must not wait for it.
fn core_ml() -> Option<&'static objc2::runtime::AnyClass> {
    static LOADED: OnceLock<bool> = OnceLock::new();
    let loaded = *LOADED.get_or_init(|| {
        // SAFETY: a system library, the text ends with zero.
        !unsafe { libc::dlopen(c"/System/Library/Frameworks/CoreML.framework/CoreML".as_ptr(), libc::RTLD_LAZY) }.is_null()
    });
    objc2::runtime::AnyClass::get(c"MLModel").filter(|_| loaded)
}

/// Prepares a downloaded model for this Mac. Returns a temporary folder with the result.
pub fn compile_model(from: &Path) -> Option<PathBuf> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let kind = core_ml()?;
    let from = url(from)?;
    // SAFETY: the path is copied before the pool ends.
    objc2::rc::autoreleasepool(|_| unsafe {
        let no_error: *mut *mut AnyObject = std::ptr::null_mut();
        let u: *mut AnyObject = msg_send![kind, compileModelAtURL: from.0.cast::<AnyObject>(), error: no_error];
        if u.is_null() {
            return None;
        }
        let c: *const std::ffi::c_char = msg_send![u, fileSystemRepresentation];
        (!c.is_null()).then(|| std::ffi::OsStr::from_bytes(std::ffi::CStr::from_ptr(c).to_bytes()).into())
    })
}

/// A model that fills in a marked part of a picture.
pub struct Model(Owned);

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const GRAY: u32 = u32::from_be_bytes(*b"L008");

/// A square buffer for the graphics chip; `set` writes one row of it.
///
/// # Safety
/// The system framework must be loaded; `kind` has `bytes` per point.
unsafe fn buffer(side: usize, kind: u32, bytes: usize, set: impl Fn(usize, &mut [u8])) -> Option<Owned> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: the buffer is locked while it is written and rows are written only within their length.
    unsafe {
        let none: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"IOSurfaceProperties".as_ptr()];
        let options: *mut AnyObject = msg_send![class!(NSDictionary), dictionaryWithObject: none, forKey: key];
        let mut b: *mut CvBuffer = std::ptr::null_mut();
        if CVPixelBufferCreate(null(), side, side, kind, options.cast_const().cast(), &raw mut b) != 0 {
            return None;
        }
        let out = Owned::new(b.cast_const().cast())?;
        if CVPixelBufferLockBaseAddress(b, 0) != 0 {
            return None;
        }
        let (row, to) = (CVPixelBufferGetBytesPerRow(b), CVPixelBufferGetBaseAddress(b).cast_mut());
        let ok = !to.is_null() && row >= side * bytes;
        for y in 0..if ok { side } else { 0 } {
            set(y, std::slice::from_raw_parts_mut(to.add(y * row), side * bytes));
        }
        CVPixelBufferUnlockBaseAddress(b, 0);
        ok.then_some(out)
    }
}

impl Model {
    pub fn load(path: &Path) -> Option<Self> {
        use objc2::runtime::{AnyClass, AnyObject};
        use objc2::msg_send;
        let kind = core_ml()?;
        let config = AnyClass::get(c"MLModelConfiguration")?;
        let path = url(path)?;
        // SAFETY: both objects are owned; the model is returned autoreleased, so it is retained.
        objc2::rc::autoreleasepool(|_| unsafe {
            let c: *mut AnyObject = msg_send![config, new];
            let c = Owned::new(c.cast_const().cast())?;
            // The graphics chip starts several times faster than the neural engine and is just as fast then.
            let () = msg_send![c.0.cast::<AnyObject>(), setComputeUnits: 1isize];
            let no_error: *mut *mut AnyObject = std::ptr::null_mut();
            let m: *mut AnyObject =
                msg_send![kind, modelWithContentsOfURL: path.0.cast::<AnyObject>(), configuration: c.0.cast::<AnyObject>(), error: no_error];
            if m.is_null() {
                return None;
            }
            let m: *mut AnyObject = msg_send![m, retain];
            Some(Self(Owned::new(m.cast_const().cast())?))
        })
    }

    /// Fills the marked points of a square picture.
    pub fn fill(&self, rgb: &[[u8; 3]], hole: &[bool], side: usize) -> Option<Vec<[u8; 3]>> {
        use objc2::runtime::{AnyClass, AnyObject};
        use objc2::{class, msg_send};
        if rgb.len() != side * side || hole.len() != side * side {
            return None;
        }
        let value = AnyClass::get(c"MLFeatureValue")?;
        let inputs = AnyClass::get(c"MLDictionaryFeatureProvider")?;
        // SAFETY: the buffers live until the end of the pool and the result is copied out before that.
        objc2::rc::autoreleasepool(|_| unsafe {
            let picture = buffer(side, BGRA, 4, |y, row| {
                for (to, c) in row.as_chunks_mut::<4>().0.iter_mut().zip(&rgb[y * side..]) {
                    *to = [c[2], c[1], c[0], 255];
                }
            })?;
            let mask = buffer(side, GRAY, 1, |y, row| {
                row.iter_mut().zip(&hole[y * side..]).for_each(|(to, h)| *to = if *h { 255 } else { 0 });
            })?;
            let text = |t: &std::ffi::CStr| -> *mut AnyObject { msg_send![class!(NSString), stringWithUTF8String: t.as_ptr()] };
            let all: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
            for (name, b) in [(c"image", &picture), (c"mask", &mask)] {
                let v: *mut AnyObject = msg_send![value, featureValueWithPixelBuffer: b.0.cast::<CvBuffer>()];
                if v.is_null() {
                    return None;
                }
                let () = msg_send![all, setObject: v, forKey: text(name)];
            }
            let no_error: *mut *mut AnyObject = std::ptr::null_mut();
            let given: *mut AnyObject = msg_send![inputs, alloc];
            let given: *mut AnyObject = msg_send![given, initWithDictionary: all, error: no_error];
            let given = Owned::new(given.cast_const().cast())?;
            let made: *mut AnyObject = msg_send![self.0.0.cast::<AnyObject>(), predictionFromFeatures: given.0.cast::<AnyObject>(), error: no_error];
            if made.is_null() {
                return None;
            }
            let v: *mut AnyObject = msg_send![made, featureValueForName: text(c"output")];
            if v.is_null() {
                return None;
            }
            let b: *const CvBuffer = msg_send![v, imageBufferValue];
            if b.is_null() || CVPixelBufferLockBaseAddress(b, 1) != 0 {
                return None;
            }
            let (from, row) = (CVPixelBufferGetBaseAddress(b), CVPixelBufferGetBytesPerRow(b));
            let fits = !from.is_null()
                && (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b), CVPixelBufferGetPixelFormatType(b)) == (side, side, BGRA)
                && row >= side * 4;
            let mut out = Vec::with_capacity(side * side);
            for y in 0..if fits { side } else { 0 } {
                let line = std::slice::from_raw_parts(from.add(y * row), side * 4);
                out.extend(line.as_chunks::<4>().0.iter().map(|c| [c[2], c[1], c[0]]));
            }
            CVPixelBufferUnlockBaseAddress(b, 1);
            fits.then_some(out)
        })
    }
}

/// The system window for choosing a folder. Must be called from the main thread and waits for the answer.
pub fn choose_folder(start: Option<&Path>) -> Option<PathBuf> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let start = start.and_then(url);
    // SAFETY: the interface is drawn on the main thread; the path is copied before the panel is gone.
    objc2::rc::autoreleasepool(|_| unsafe {
        let p: *mut AnyObject = msg_send![class!(NSOpenPanel), openPanel];
        if p.is_null() {
            return None;
        }
        let () = msg_send![p, setCanChooseFiles: false];
        let () = msg_send![p, setCanChooseDirectories: true];
        let () = msg_send![p, setCanCreateDirectories: true];
        let () = msg_send![p, setAllowsMultipleSelection: false];
        if let Some(u) = &start {
            let () = msg_send![p, setDirectoryURL: u.0.cast::<AnyObject>()];
        }
        let answer: isize = msg_send![p, runModal];
        // NSModalResponseOK
        if answer != 1 {
            return None;
        }
        let u: *mut AnyObject = msg_send![p, URL];
        if u.is_null() {
            return None;
        }
        let c: *const std::ffi::c_char = msg_send![u, fileSystemRepresentation];
        (!c.is_null()).then(|| std::ffi::OsStr::from_bytes(std::ffi::CStr::from_ptr(c).to_bytes()).into())
    })
}

pub fn set_wallpaper(path: &Path) -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let Some(u) = url(path) else { return false };
    // SAFETY: called from the window's main thread; mainScreen may be nil.
    unsafe {
        let screen: *mut AnyObject = msg_send![class!(NSScreen), mainScreen];
        if screen.is_null() {
            return false;
        }
        let space: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let options: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        let none = std::ptr::null_mut::<*mut AnyObject>();
        msg_send![space, setDesktopImageURL: u.0.cast::<AnyObject>(), forScreen: screen, options: options, error: none]
    }
}

#[derive(Clone)]
pub struct Pixels {
    pub size: [usize; 2],
    pub px: Vec<Color32>,
}

impl Pixels {
    /// Rotation by the EXIF tag (1 to 8).
    pub fn oriented(self, o: u16) -> Pixels {
        if !(2..=8).contains(&o) {
            return self;
        }
        let [w, h] = self.size;
        let (nw, nh) = if o >= 5 { (h, w) } else { (w, h) };
        let mut px = Vec::with_capacity(w * h);
        for y in 0..nh {
            for x in 0..nw {
                let (sx, sy) = match o {
                    2 => (w - 1 - x, y),
                    3 => (w - 1 - x, h - 1 - y),
                    4 => (x, h - 1 - y),
                    5 => (y, x),
                    6 => (y, h - 1 - x),
                    7 => (w - 1 - y, h - 1 - x),
                    _ => (w - 1 - y, x),
                };
                px.push(self.px[sy * w + sx]);
            }
        }
        Pixels { size: [nw, nh], px }
    }

    /// Fast downscaling by averaging; quite enough for tiny thumbnails.
    pub fn shrunk(&self, max_px: usize) -> Pixels {
        let [w, h] = self.size;
        let long = w.max(h);
        if long <= max_px {
            return self.clone();
        }
        let nw = (w * max_px / long).max(1);
        let nh = (h * max_px / long).max(1);
        let mut px = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
            for x in 0..nw {
                let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
                let mut s = [0u32; 4];
                for sy in y0..y1 {
                    for c in &self.px[sy * w + x0..sy * w + x1] {
                        for (a, b) in s.iter_mut().zip(c.to_array()) {
                            *a += b as u32;
                        }
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u32;
                let [r, g, b, a] = s.map(|v| (v / n) as u8);
                px.push(Color32::from_rgba_premultiplied(r, g, b, a));
            }
        }
        Pixels { size: [nw, nh], px }
    }
}

/// Height of the camera notch at the top edge of the display, in points.
pub fn notch_height() -> f32 {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    #[repr(C)]
    struct Insets {
        top: f64,
        left: f64,
        bottom: f64,
        right: f64,
    }
    // SAFETY: NSEdgeInsets is four doubles; the names only serve to describe the type.
    unsafe impl objc2::Encode for Insets {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
            "NSEdgeInsets",
            &[f64::ENCODING, f64::ENCODING, f64::ENCODING, f64::ENCODING],
        );
    }
    // SAFETY: called from the window's main thread; mainScreen may be nil.
    unsafe {
        let screen: *mut AnyObject = msg_send![class!(NSScreen), mainScreen];
        if screen.is_null() {
            return 0.0;
        }
        let i: Insets = msg_send![screen, safeAreaInsets];
        i.top as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Pixels {
        // 1 2 3
        // 4 5 6
        let px = (1..=6).map(Color32::from_gray).collect();
        Pixels { size: [3, 2], px }
    }

    fn grays(p: &Pixels) -> Vec<u8> {
        p.px.iter().map(|c| c.r()).collect()
    }

    #[test]
    fn half_black_edge_goes_away() {
        let mut px = vec![Color32::from_gray(100); 48];
        px[..8].fill(Color32::from_gray(30));
        whole_edges([8, 6], &mut px);
        assert!(px.iter().all(|c| c.r() == 100));
        // A dark thing at the edge that is only a part of the row stays.
        px[..4].fill(Color32::from_gray(30));
        whole_edges([8, 6], &mut px);
        assert!(px[0].r() == 30 && px[7].r() == 100);
    }

    #[test]
    fn orientation() {
        // 6 = needs a 90° clockwise rotation.
        let p = sample().oriented(6);
        assert_eq!(p.size, [2, 3]);
        assert_eq!(grays(&p), [4, 1, 5, 2, 6, 3]);
        // 8 = 90° counterclockwise.
        assert_eq!(grays(&sample().oriented(8)), [3, 6, 2, 5, 1, 4]);
        assert_eq!(grays(&sample().oriented(3)), [6, 5, 4, 3, 2, 1]);
        assert_eq!(grays(&sample().oriented(1)), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn shrink_keeps_shape() {
        let p = Pixels { size: [400, 200], px: vec![Color32::from_gray(80); 80_000] };
        let s = p.shrunk(100);
        assert_eq!(s.size, [100, 50]);
        assert!(s.px.iter().all(|c| c.r() == 80));
    }
}
