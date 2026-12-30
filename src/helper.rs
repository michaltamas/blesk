//! Talking to the helper about pictures. A picture is given to it as raw points in a temporary file,
//! questions and answers are lines of text.

use crate::mac::Pixels;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// The first answer also loads the model.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Talk {
    run: Child,
    ask: ChildStdin,
    answers: Receiver<String>,
    /// For pictures there and masks back.
    pub file: PathBuf,
}

impl Talk {
    pub fn start(helper: &Path, about: &str) -> Option<Self> {
        let mut run = Command::new(helper).arg(about).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (ask, out) = (run.stdin.take()?, run.stdout.take()?);
        let (tx, answers) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(l) = l.strip_prefix('#')
                    && tx.send(l.to_owned()).is_err()
                {
                    return;
                }
            }
        });
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        Some(Self { run, ask, answers, file: std::env::temp_dir().join(format!("blesk-helper-{}-{n}", std::process::id())) })
    }

    /// `None` when the helper does not work or answer in time.
    pub fn ask(&mut self, line: &str) -> Option<String> {
        writeln!(self.ask, "{line}").ok()?;
        self.answers.recv_timeout(PATIENCE).ok()
    }

    /// Gives it a picture and returns what it says about it.
    pub fn show(&mut self, px: &Pixels) -> Option<String> {
        let raw: Vec<u8> = px.px.iter().flat_map(|c| c.to_array()).collect();
        std::fs::write(&self.file, raw).ok()?;
        let answer = self.ask(&format!("P\t{}\t{}\t{}", px.size[0], px.size[1], self.file.display()));
        // Nothing may stay on the disk when the app ends meanwhile.
        let _ = std::fs::remove_file(&self.file);
        answer
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.run.kill();
        let _ = self.run.wait();
        let _ = std::fs::remove_file(&self.file);
    }
}
