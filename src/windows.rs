//! `aheno run` on Windows: heavy commands take turns. A turn is a file opened
//! without sharing, so Windows frees it even if we crash.
mod guard;
mod hooks;
mod pressure;

use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    process::{exit, Command},
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

const HELP: &str = "
  aheno run [options] <command>  wait for a turn and run a command
    --slots <n>                  heavy jobs allowed at once (default: 1)
    --max-wait <seconds>         extra wait for memory after a turn (default: 60)
  aheno setup <claude|codex>     wait before heavy agent commands
  aheno uninstall <claude|codex> remove this executable's hook
  aheno guard <command>          manage CPU for a command and its children
  aheno check                    show CPU and physical memory use
  aheno version                  the version

  Examples: aheno run --slots 2 cargo test
            aheno guard claude.exe
";

const ERROR_SHARING_VIOLATION: i32 = 32;

/// Ctrl-C and Ctrl-Break already reach the child through the console. We stay to
/// keep its turn and to pass on its exit code.
unsafe extern "system" fn leave_to_child(event: u32) -> i32 {
    (event <= 1) as i32
}

fn fail(msg: &str) -> ! {
    eprintln!("aheno: {msg}");
    exit(2)
}

fn home() -> PathBuf {
    env::var_os("AHENO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default()).join(".aheno"))
}

fn try_lock(name: &str) -> io::Result<Option<File>> {
    fs::create_dir_all(home())?;
    let path = home().join(format!("{name}.lock"));
    match OpenOptions::new().create(true).truncate(false).write(true).share_mode(0).open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) => Err(e),
    }
}

fn free_slot(slots: usize) -> io::Result<Option<File>> {
    for i in 0..slots {
        if let Some(f) = try_lock(&format!("slot-{i}"))? {
            return Ok(Some(f));
        }
    }
    Ok(None)
}

/// Stands in line until it is this job's turn. It ends when the file is closed.
fn turn(slots: usize) -> io::Result<File> {
    let mut told = false;
    let mut wait = |why: &str| {
        if !told {
            eprintln!("aheno: waiting, {why}");
            told = true;
        }
        thread::sleep(Duration::from_millis(100));
    };
    let _line = loop {
        match try_lock("run-line")? {
            Some(f) => break f,
            None => wait("other jobs are ahead"),
        }
    };
    loop {
        match free_slot(slots)? {
            Some(f) => return Ok(f),
            None => wait(&format!("{slots} heavy job(s) already running")),
        }
    }
}

fn run(slots: usize, wait: Duration, cmd: &[OsString]) -> io::Result<i32> {
    // A job inside a job already has a turn. Waiting again would deadlock.
    let slot = match env::var_os("AHENO_JOB") {
        Some(_) => None,
        // Without a place to write nobody can take turns. The command matters more.
        None => turn(slots).map_err(|e| eprintln!("aheno: not waiting for a turn: {}: {e}", home().display())).ok(),
    };
    if slot.is_some() {
        let since = std::time::Instant::now();
        let mut monitor = pressure::Monitor::default();
        while since.elapsed() < wait && monitor.sample().memory.is_some_and(|m| m >= pressure::MEMORY.0) {
            thread::sleep(pressure::WINDOW);
        }
    }
    launch(cmd, None)
}

fn launch(cmd: &[OsString], mut guard: Option<guard::Guard>) -> io::Result<i32> {
    unsafe { SetConsoleCtrlHandler(Some(leave_to_child), 1) };
    let mut command = Command::new(&cmd[0]);
    if guard.is_none() {
        command.env("AHENO_JOB", "1");
    }
    let mut child = match command.args(&cmd[1..]).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("aheno: {}: {e}", cmd[0].to_string_lossy());
            return Ok(if e.kind() == io::ErrorKind::NotFound { 127 } else { 126 });
        }
    };
    if let Some(guard) = &mut guard {
        if let Err(e) = guard.watch(&child) {
            eprintln!("aheno: CPU control unavailable: {e}");
        }
    }
    Ok(child.wait()?.code().unwrap_or(1))
}

/// Only options before the command belong to aheno.
fn options(mut a: &[OsString]) -> (usize, Duration, &[OsString]) {
    let mut slots = 1;
    let mut wait = 60;
    while let Some(flag) = a.first().map(|f| f.to_string_lossy()).filter(|f| f.starts_with("--")) {
        if flag == "--" {
            a = &a[1..];
            break;
        }
        if flag != "--slots" && flag != "--max-wait" {
            fail(&format!("unknown option {flag}"));
        }
        let Some(n) = a.get(1).and_then(|v| v.to_str()?.parse::<u64>().ok()) else { fail(&format!("{flag} needs a number")) };
        if flag == "--slots" {
            slots = usize::try_from(n.max(1)).unwrap_or_else(|_| fail("--slots is too large"));
        } else {
            wait = n;
        }
        a = &a[2..];
    }
    (slots, Duration::from_secs(wait), a)
}

pub fn main() {
    let a: Vec<OsString> = env::args_os().skip(1).collect();
    let words: Vec<_> = a.iter().map(|w| w.to_string_lossy()).collect();
    let words: Vec<&str> = words.iter().map(|w| w.as_ref()).collect();
    match words[..] {
        [] | ["help" | "--help" | "-h"] | ["help", "run"] | ["run", "--help" | "-h", ..] => print!("{HELP}"),
        ["version" | "--version" | "-V"] => println!("aheno {}", env!("CARGO_PKG_VERSION")),
        ["version" | "--version" | "-V", extra, ..] => {
            fail(&format!("version takes nothing after it, but got {extra}. Try: aheno help"))
        }
        ["setup" | "uninstall", agent] => hooks::configure(agent, words[0] == "setup").unwrap_or_else(|e| fail(&e.to_string())),
        ["setup" | "uninstall", ..] => fail("choose one agent: claude or codex"),
        ["hook"] => hooks::hook(),
        ["guard", _, ..] => {
            let guard = guard::Guard::attach().unwrap_or_else(|e| fail(&format!("cannot start guard: {e}")));
            exit(launch(&a[1..], Some(guard)).unwrap_or_else(|e| fail(&e.to_string())))
        }
        ["guard"] => fail("guard needs a command, for example: aheno guard claude.exe"),
        ["check"] => {
            let mut m = pressure::Monitor::default();
            m.sample();
            thread::sleep(pressure::WINDOW);
            let r = m.sample();
            let pct = |v: Option<u32>| v.map_or_else(|| "unknown".into(), |n| format!("{n}%"));
            println!("CPU: {}   memory: {}", pct(r.cpu), pct(r.memory));
        }
        ["run", ..] => {
            let (slots, wait, cmd) = options(&a[1..]);
            if cmd.is_empty() {
                fail("run needs a command, for example: aheno run --slots 2 cargo test");
            }
            exit(run(slots, wait, cmd).unwrap_or_else(|e| fail(&e.to_string())))
        }
        ["help" | "--help" | "-h", other, ..] | [other, ..] => {
            fail(&format!("{other} is not supported on Windows. Try: aheno help"))
        }
    }
}
