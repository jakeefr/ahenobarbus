//! Opt in one agent at a time. A hook only waits. It never executes the
//! command it reads or changes the agent's permission decision.
use super::{
    pressure::{Monitor, WINDOW},
    try_lock,
};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr, thread,
    time::{Duration, Instant},
};

fn group(agent: &str, program: &str) -> io::Result<Value> {
    if agent == "claude" {
        return Ok(json!({"matcher": "Bash|PowerShell", "hooks": [
            {"type": "command", "command": program, "args": ["hook"], "timeout": 40}
        ]}));
    }
    // Codex accepts a command line. Avoid shell expansion inside double quotes.
    if program.contains(['"', '%', '$', '`', '!', '\n', '\r']) {
        return Err(io::Error::other("move aheno to a path without shell expansion characters"));
    }
    let command = format!("\"{}\" hook", program.replace('\\', "/"));
    if agent == "cursor" {
        return Ok(json!({"command": command, "timeout": 40}));
    }
    Ok(json!({"matcher": "Bash", "hooks": [{"type": "command", "command": command, "timeout": 40}]}))
}

fn settings(agent: &str) -> io::Result<PathBuf> {
    let (key, folder, file) = match agent {
        "codex" => ("CODEX_HOME", ".codex", "hooks.json"),
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
        "cursor" => ("USERPROFILE", ".cursor", "hooks.json"),
        _ => return Err(io::Error::other("choose claude, codex or cursor")),
    };
    let root = env::var_os(key)
        .filter(|_| agent != "cursor")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(folder)))
        .filter(|p| p.is_absolute() && p.is_dir())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("cannot find the {agent} settings directory")))?;
    Ok(root.join(file))
}

fn edit(doc: &mut Value, ours: Value, add: bool, cursor: bool) -> io::Result<bool> {
    let invalid = || io::Error::other("unexpected settings format, file left alone");
    let root = doc.as_object_mut().ok_or_else(invalid)?;
    let event = if cursor { "beforeShellExecution" } else { "PreToolUse" };
    if cursor && add && root.entry("version").or_insert(json!(1)) != &json!(1) {
        return Err(invalid());
    }
    if !add && root.get("hooks").and_then(|h| h.get(event)).is_none() {
        return Ok(false);
    }
    let events = root.entry("hooks").or_insert(json!({})).as_object_mut().ok_or_else(invalid)?;
    let groups = events.entry(event).or_insert(json!([])).as_array_mut().ok_or_else(invalid)?;
    if add {
        if groups.contains(&ours) {
            return Ok(false);
        }
        groups.push(ours);
    } else {
        let Some(i) = groups.iter().position(|g| g == &ours) else { return Ok(false) };
        groups.remove(i);
        if groups.is_empty() {
            events.shift_remove(event);
            if events.is_empty() {
                root.shift_remove("hooks");
            }
        }
    }
    Ok(true)
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Preserve the existing settings file's access controls.
fn replace(path: &Path, temp: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (old, new) = (wide(path), wide(temp));
    let ok = unsafe { ReplaceFileW(old.as_ptr(), new.as_ptr(), ptr::null(), 0, ptr::null(), ptr::null()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn confirm(text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO};
    let text: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            windows_sys::core::w!("ahenobarbus"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}

pub fn configure(agent: &str, add: bool) -> io::Result<()> {
    let path = match settings(agent) {
        Err(e) if !add && e.kind() == io::ErrorKind::NotFound => return Ok(()),
        path => path?,
    };
    let exe = env::current_exe()?;
    let ours = group(agent, exe.to_str().ok_or_else(|| io::Error::other("invalid executable path"))?)?;
    if path.is_symlink() {
        return Err(io::Error::other("settings file is a symlink, left alone"));
    }
    let before = read(&path)?;
    let mut doc = match &before {
        Some(bytes) => serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))?,
        None => json!({}),
    };
    if !edit(&mut doc, ours, add, agent == "cursor")? {
        println!("No change to {}", path.display());
        return Ok(());
    }
    if add
        && !confirm(&format!(
            "Let aheno delay heavy {agent} commands for up to 30 seconds across your projects?\n\nProgram: {}\nSettings: {}",
            exe.display(),
            path.display()
        ))
    {
        return Err(io::Error::other("setup cancelled"));
    }
    // Write beside the original, then replace it in one step.
    let temp = path.with_extension(format!("aheno-{}.tmp", std::process::id()));
    let mut f = fs::File::create_new(&temp)?;
    let result = (|| {
        serde_json::to_writer_pretty(&mut f, &doc)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        if read(&path)? != before {
            return Err(io::Error::other("settings changed during setup, try again"));
        }
        if before.is_some() {
            replace(&path, &temp)
        } else {
            fs::rename(&temp, &path)
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result?;
    println!("Updated {}", path.display());
    if add && agent != "cursor" {
        println!("Start a new session and review the hook in /hooks.");
    }
    Ok(())
}

// Recognize common direct build commands without trying to evaluate shell code.
fn heavy(command: &str) -> bool {
    scan(&command.to_ascii_lowercase(), 2)
}

// Spaces in program paths and separators in echoed text are literal.
fn split_unquoted(line: &str, separator: fn(char) -> bool) -> impl Iterator<Item = &str> {
    let mut quote = None;
    line.split(move |c| {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            if !matches!(c, '"' | '\'') {
                return separator(c);
            }
            quote = Some(c);
        }
        false
    })
    .filter(|word| !word.is_empty())
}

fn scan(line: &str, shells_left: u8) -> bool {
    split_unquoted(line, |c| matches!(c, ';' | '|' | '&' | '\n')).any(|part| {
        let mut words = split_unquoted(part, char::is_whitespace);
        let name = words.next().unwrap_or("").trim_matches(['\'', '"']).rsplit(['/', '\\']).next().unwrap_or("");
        let name = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".cmd")).unwrap_or(name);
        if matches!(name, "cmd" | "powershell" | "pwsh" | "bash" | "sh") {
            if shells_left == 0 || !words.any(|w| matches!(w, "/c" | "-c" | "-lc" | "-command")) {
                return false;
            }
            let rest = words.collect::<Vec<_>>().join(" ");
            let inner = ['"', '\'']
                .into_iter()
                .find_map(|q| {
                    let inner = rest.strip_prefix(q)?.strip_suffix(q)?;
                    // cmd /c ""path with spaces" build" wraps the whole line.
                    // In /c "path with spaces" "build" the quotes belong to the arguments.
                    (inner.starts_with(q) || !inner.contains(q)).then_some(inner)
                })
                .unwrap_or(&rest);
            return scan(inner, shells_left - 1);
        }
        let mut sub = words.next().unwrap_or("").trim_matches(['"', '\'']);
        if sub == "run" && matches!(name, "npm" | "pnpm" | "yarn" | "bun") {
            sub = words.next().unwrap_or("").trim_matches(['"', '\'']);
        }
        match name {
            "cargo" => matches!(sub, "build" | "test" | "check" | "clippy" | "bench" | "run" | "b" | "t"),
            "dotnet" | "go" | "npm" | "pnpm" | "yarn" | "bun" => matches!(sub, "build" | "test" | "publish" | "lint"),
            "cmake" => sub == "--build",
            "python" | "py" => sub == "-m" && words.next() == Some("pytest"),
            "msbuild" | "ninja" | "make" | "rustc" | "pytest" | "tsc" => true,
            _ => false,
        }
    })
}

pub fn hook() {
    let Ok(input) = serde_json::from_reader::<_, Value>(io::stdin().lock().take(1 << 20)) else { return };
    let cursor = input["hook_event_name"] == "beforeShellExecution";
    let line = if cursor {
        &input["command"]
    } else if matches!(input["tool_name"].as_str(), Some("Bash" | "PowerShell")) && !input["cursor_version"].is_string() {
        &input["tool_input"]["command"]
    } else {
        return;
    };
    if env::var_os("AHENO_JOB").is_none() && line.as_str().is_some_and(heavy) {
        let mut monitor = Monitor::default();
        let start = Instant::now();
        monitor.sample();
        let mut reason = None;
        while start.elapsed() < Duration::from_secs(30) {
            thread::sleep(WINDOW);
            if let Some(pressure) = monitor.pressure_reason() {
                reason = Some(pressure);
            } else if matches!(try_lock("slot-0"), Ok(None)) {
                reason = Some("queue");
            } else {
                break;
            }
        }
        if let Some(reason) = reason {
            super::display::record(&format!("agent command waited {} ms, last reason: {reason}", start.elapsed().as_millis()));
        }
    }
    if cursor {
        println!("{}", json!({"permission":"allow"}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        for agent in ["codex", "cursor", "claude"] {
            let cursor = agent == "cursor";
            let before = json!({"version":1,"hooks":{"other":[1]}});
            let mut doc = before.clone();
            let ours = group(agent, r"C:\Program Files\aheno.exe").unwrap();
            assert!(edit(&mut doc, ours.clone(), true, cursor).unwrap());
            assert!(!edit(&mut doc, ours.clone(), true, cursor).unwrap());
            assert!(edit(&mut doc, ours, false, cursor).unwrap());
            assert_eq!(before, doc);
        }
    }

    #[test]
    fn recognizes_common_windows_commands() {
        for line in [
            r#"& "C:\Program Files\dotnet\dotnet.exe" build"#,
            r#"cmd /d /c ""C:\Program Files\nodejs\npm.cmd" run build""#,
            r#"cmd /c "C:\Program Files\dotnet.exe" "build""#,
            "bash -lc 'cargo test'",
            r#"powershell.exe -Command "cd app; cargo test""#,
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -c "& 'C:\Program Files\dotnet.exe' test""#,
            r#"cmd.exe /d /c "cargo test""#,
            "pwsh -Command dotnet build",
            r"C:\bin\cargo.exe test",
            "cd app && npm.cmd run build",
            "dotnet test",
            "MSBuild.exe a.sln",
            "py -m pytest",
        ] {
            assert!(heavy(line), "{line}");
        }
        for line in [
            r#"echo "status && cargo test""#,
            "Write-Output 'a; npm run build'",
            "echo cargo build",
            "git status",
            "cargo fmt",
            "npm --version",
            "aheno run cargo test",
        ] {
            assert!(!heavy(line), "{line}");
        }
    }
}
