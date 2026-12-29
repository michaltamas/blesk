//! Lists the finished previews inside photos and how much had to be read for them.
//! Run: `cargo run --example embedded_previews -- <photo>…`

#[allow(dead_code)]
#[path = "../src/raw.rs"]
mod raw;

use std::borrow::Cow;
use std::cell::RefCell;
use std::os::unix::fs::FileExt;

struct File {
    f: std::fs::File,
    size: usize,
    parts: RefCell<Vec<(usize, Vec<u8>)>>,
}

impl raw::Bytes for File {
    fn size(&self) -> usize {
        self.size
    }
    fn get(&self, off: usize, n: usize) -> Option<Cow<'_, [u8]>> {
        let end = off.checked_add(n).filter(|e| *e <= self.size)?;
        let have = |p: &(usize, Vec<u8>)| (off >= p.0 && end <= p.0 + p.1.len()).then(|| p.1[off - p.0..end - p.0].to_vec());
        if let Some(v) = self.parts.borrow().iter().find_map(have) {
            return Some(Cow::Owned(v));
        }
        let mut b = vec![0; n.max(64 << 10).min(self.size - off)];
        self.f.read_exact_at(&mut b, off as u64).ok()?;
        println!("   read from {off}, {} kB", b.len() >> 10);
        let out = b[..n].to_vec();
        self.parts.borrow_mut().push((off, b));
        Some(Cow::Owned(out))
    }
}

fn main() {
    for p in std::env::args().skip(1) {
        let f = std::fs::File::open(&p).expect("file");
        let size = f.metadata().expect("metadata").len() as usize;
        println!("{} MB, {}", size >> 20, p.rsplit('/').next().unwrap_or(""));
        let e = raw::embedded(&File { f, size, parts: RefCell::default() });
        for j in &e.jpegs {
            println!("   preview {} × {}, {} kB from {}", j.w, j.h, j.len >> 10, j.off);
        }
        println!("   sensor {:?}, orientation {}", e.sensor, e.orientation);
    }
}
