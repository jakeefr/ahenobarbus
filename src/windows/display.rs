use super::{agents, login, pressure};
use std::{
    io::{self, IsTerminal},
    thread,
};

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
