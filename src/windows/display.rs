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
        let _ = f.write_all(format!("{now}  {event}\n").as_bytes());
    }
}

pub fn log() -> io::Result<()> {
    match fs::read_to_string(home().join("windows.log")) {
        Ok(text) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            for line in text.lines().rev().take(30) {
                if let Some((when, msg)) = line.split_once("  ") {
                    if let Ok(t) = when.parse::<u64>() {
                        println!("{:>6}s ago  {msg}", now.saturating_sub(t));
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => println!("No waits or changes yet."),
        Err(e) => return Err(e),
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
