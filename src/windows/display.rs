//! The log deliberately omits paths, arguments, and command text.
use super::{agents, home, login, pressure};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn record(event: &str) {
    let _ = fs::create_dir_all(home());
    let file = home().join("windows.log");
    if fs::metadata(&file).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = fs::rename(&file, home().join("windows.previous.log"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(file) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let _ = f.write_all(format!("{now}  pid {}  {event}\n", std::process::id()).as_bytes());
    }
}

pub fn log() -> io::Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut shown = 0;
    for file in ["windows.log", "windows.previous.log"] {
        let text = match fs::read_to_string(home().join(file)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for line in text.lines().rev() {
            let Some((when, msg)) = line.split_once("  ") else { continue };
            let Ok(t) = when.parse::<u64>() else { continue };
            println!("{:>6}s ago  {msg}", now.saturating_sub(t));
            shown += 1;
            if shown == 30 {
                return Ok(());
            }
        }
    }
    if shown == 0 {
        println!("No waits or changes yet.");
    }
    Ok(())
}

pub fn top() -> io::Result<()> {
    let live = io::stdout().is_terminal();
    let mut monitor = pressure::Monitor::default();
    monitor.sample();
    thread::sleep(pressure::WINDOW);
    loop {
        let r = monitor.sample();
        if live {
            print!("\x1b[2J\x1b[H");
        }
        println!("ahenobarbus   guard {}\n", if login::active() { "on" } else { "off" });
        for (label, value) in [("CPU", r.cpu), ("memory", r.memory)] {
            if let Some(p) = value {
                let width = (p / 4) as usize;
                println!("{label:6} [{}{}] {p:3}%", "#".repeat(width), "-".repeat(25 - width));
            }
        }
        println!();
        agents::show()?;
        if !live {
            return Ok(());
        }
        println!("\nCtrl-C to close");
        thread::sleep(pressure::WINDOW * 4);
    }
}
