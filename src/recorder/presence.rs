//! Whether somebody is there.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Seconds without input.
const AWAY: &str = "120";

/// A playing video counts: players tell the desktop.
pub struct Presence {
    pub away: Arc<AtomicBool>,
    pub program: Option<Child>,
}

impl Presence {
    pub fn new() -> Self {
        let away = Arc::new(AtomicBool::new(false));
        let mut command = Command::new("swayidle");
        command
            .args(["-w", "timeout", AWAY, "echo away", "resume", "echo back"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut program = command
            .spawn()
            .inspect_err(|error| {
                log::warn!("swayidle does not start, so time away counts too: {error}")
            })
            .ok();
        if let Some(lines) = program.as_mut().and_then(|program| program.stdout.take()) {
            let away = away.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(lines).lines().map_while(Result::ok) {
                    away.store(line.trim() == "away", Ordering::Relaxed);
                }
                away.store(false, Ordering::Relaxed);
            });
        }
        Presence { away, program }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(program) = &mut self.program {
            let _ = program.kill();
            let _ = program.wait();
        }
    }
}
