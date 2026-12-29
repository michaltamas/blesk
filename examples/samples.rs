//! Makes neutral sample landscapes in the `samples` folder (no real photos).
//! Run: `cargo run --example samples`

use image::{Rgb, RgbImage};
use std::path::Path;

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

fn picture(seed: u32, w: u32, h: u32) -> RgbImage {
    let s = seed as f32;
    let skies = [
        ([0.10, 0.16, 0.34], [0.96, 0.62, 0.40]),
        ([0.30, 0.52, 0.80], [0.86, 0.91, 0.95]),
        ([0.07, 0.08, 0.18], [0.35, 0.30, 0.52]),
        ([0.44, 0.60, 0.68], [0.95, 0.88, 0.74]),
        ([0.16, 0.30, 0.42], [0.62, 0.78, 0.76]),
    ];
    let lands = [[0.10, 0.17, 0.16], [0.16, 0.24, 0.14], [0.09, 0.09, 0.15], [0.27, 0.20, 0.15]];
    let (top, low) = skies[seed as usize % 5];
    let land = lands[(seed as usize * 3 + 1) % 4];
    let sun = [(s * 0.37).fract() * 0.7 + 0.15, 0.28 + (s * 0.71).fract() * 0.25];
    let aspect = w as f32 / h as f32;
    RgbImage::from_fn(w, h, |x, y| {
        let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut c = mix(top, low, v * 1.55);
        let d = (((u - sun[0]) * aspect).powi(2) + (v - sun[1]).powi(2)).sqrt();
        c = mix(c, [1.0, 0.93, 0.78], (1.0 - d * 2.6).max(0.0).powi(2) * 0.75);
        c = mix(c, [1.0, 0.97, 0.90], ((0.045 - d) * 160.0).clamp(0.0, 1.0));
        for k in 0..5 {
            let q = k as f32;
            let f = 2.2 + q * 1.7;
            let ridge = 0.46
                + q * 0.105
                + 0.075 * ((u * aspect * f + s * 1.9 + q * 2.4).sin())
                + 0.030 * ((u * aspect * f * 2.7 + s * 0.8).sin())
                + 0.008 * ((u * aspect * f * 11.0 + q).sin());
            if v > ridge {
                c = mix(mix(low, land, 0.35), land, q / 4.0);
                c = mix(c, [0.0; 3], ((v - ridge) * 0.7).min(0.35));
            }
        }
        // Fine grain so that sharpness can be seen.
        let n = ((x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)) >> 13) & 15;
        Rgb(c.map(|z| (z * 255.0 + n as f32 * 0.5 - 4.0).clamp(0.0, 255.0) as u8))
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
    for d in ["Mountains", "Sea"] {
        std::fs::create_dir_all(dir.join(d))?;
    }
    for i in 0..26u32 {
        let (w, h) = if i % 7 == 3 { (1600, 2400) } else { (2400, 1600) };
        let img = picture(i + 1, w, h);
        let to = match i {
            22 | 23 => dir.join("Mountains"),
            24 | 25 => dir.join("Sea"),
            _ => dir.clone(),
        };
        let name = format!("Landscape {:02}", i + 1);
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 88).encode_image(&img)?;
        let jpg = jpg.into_inner();
        if i % 5 == 1 {
            // A RAF header with an embedded preview: tests the path RAW files take.
            let mut raf = vec![0u8; 160];
            raf[..15].copy_from_slice(b"FUJIFILMCCD-RAW");
            raf[84..88].copy_from_slice(&160u32.to_be_bytes());
            raf[88..92].copy_from_slice(&(jpg.len() as u32).to_be_bytes());
            raf.extend(jpg);
            std::fs::write(to.join(format!("{name}.raf")), raf)?;
        } else {
            std::fs::write(to.join(format!("{name}.jpg")), jpg)?;
        }
    }
    Ok(())
}
