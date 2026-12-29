//! Is there a newer version? Blesk looks at the address of the latest release on GitHub at most once a day.
//! Nothing about the user or the photos is sent, and nothing is downloaded or installed by itself.

use eframe::egui;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const LATEST: &str = "https://github.com/michaltamas/blesk/releases/latest";
const DAY: i64 = 24 * 3600;

/// A version newer than this one.
static FOUND: Mutex<Option<String>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn found() -> Option<String> {
    FOUND.lock().ok()?.clone()
}

fn now() -> i64 {
    crate::scan::seconds(Ok(std::time::SystemTime::now()))
}

/// Asks in the background when the last time was more than a day ago; returns the time to remember.
pub fn look(last: i64, ctx: &egui::Context) -> Option<i64> {
    let now = now();
    // A clock that was set back must not turn the check off for good.
    if (0..DAY).contains(&(now - last)) || BUSY.swap(true, Ordering::SeqCst) {
        return None;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Some(v) = ask(LATEST).filter(|v| newer(v, env!("CARGO_PKG_VERSION"))) {
            if let Ok(mut f) = FOUND.lock() {
                *f = Some(v);
            }
            ctx.request_repaint();
        }
        BUSY.store(false, Ordering::SeqCst);
    });
    Some(now)
}

/// The page of the latest release only redirects to its address, which ends with the version.
fn ask(address: &str) -> Option<String> {
    let out = Command::new("/usr/bin/curl")
        .args(["-q", "-sI", "--proto", "=https", "--connect-timeout", "10", "--max-time", "20", "-A", "Blesk"])
        .args(["-o", "/dev/null", "-w", "%{redirect_url}", "--", address])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    version(std::str::from_utf8(&out.stdout).ok()?)
}

fn version(address: &str) -> Option<String> {
    let v = address.trim().split_once("/releases/tag/v")?.1;
    let fine = !v.is_empty() && v.len() < 20 && v.split('.').all(|p| p.parse::<u32>().is_ok());
    fine.then(|| v.to_owned())
}

fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).chain([0; 4]).take(4).collect::<Vec<_>>();
    parts(a) > parts(b)
}

pub fn open(v: &str) {
    let _ = Command::new("open").arg(format!("https://github.com/michaltamas/blesk/releases/tag/v{v}")).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("1.10.0", "1.9.3") && newer("2.0", "1.99.99") && newer("1.2.1", "1.2"));
        assert!(!newer("1.2.0", "1.2.0") && !newer("1.2", "1.2.0") && !newer("1.1.9", "1.2.0"));
    }

    #[test]
    fn only_a_version_is_accepted() {
        let at = |v: &str| version(&format!("https://github.com/michaltamas/blesk/releases/tag/v{v}"));
        assert_eq!(at("1.2.0").as_deref(), Some("1.2.0"));
        assert_eq!((at(""), at("1.2;rm"), at("1..2")), (None, None, None));
        assert_eq!(version("https://github.com/michaltamas/blesk/releases"), None);
    }

    /// Over the internet: `cargo test --release latest_release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn latest_release() {
        println!("{:?}", ask(LATEST));
        assert!(ask(LATEST).is_some());
    }
}
