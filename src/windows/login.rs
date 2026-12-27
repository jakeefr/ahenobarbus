//! A per-user login entry is also the opt-in. A guard holds an exclusive file
//! while running. Windows releases it on a crash, so wrappers can let go.
use super::{home, hooks, pressure, try_lock};
use std::{
    env, fs, io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr, thread,
};
use windows_sys::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, WAIT_TIMEOUT},
        System::{
            Registry::*,
            Threading::{CreateProcessW, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW},
        },
    },
};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("ahenobarbus");

fn command() -> io::Result<Vec<u16>> {
    let line = format!("\"{}\" background", env::current_exe()?.display());
    let wide: Vec<_> = line.encode_utf16().chain([0]).collect();
    if wide.len() > 260 {
        return Err(io::Error::other("move aheno to a shorter path"));
    }
    Ok(wide)
}

fn registered() -> io::Result<bool> {
    let mut data = [0u16; 260];
    let mut size = std::mem::size_of_val(&data) as u32;
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, ptr::null_mut(), data.as_mut_ptr().cast(), &mut size)
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    if data[..size as usize / 2] != command()? {
        return Err(io::Error::other("another aheno installation owns the login entry"));
    }
    Ok(true)
}

pub fn configure(add: bool) -> io::Result<()> {
    let exists = registered()?;
    if add == exists {
        return if add { start() } else { Ok(()) };
    }
    let cmd = command()?;
    if add && !hooks::confirm(&format!("Start aheno now and at login? It can slow jobs launched with aheno run and briefly pause the newest one when memory is critical.\n\n{}", env::current_exe()?.display())) {
        return Err(io::Error::other("setup cancelled"));
    }
    // Do not hold a lock while a person is reading the dialog. Another
    // installation may have registered itself while we were waiting.
    // Uninstall must still work if the home directory became read-only.
    let _setup = match try_lock("guard-setup") {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => return Err(io::Error::other("another guard setup is in progress")),
        Err(e) if add => return Err(e),
        Err(_) => None,
    };
    if registered()? != exists {
        return Err(io::Error::other("login entry changed during setup, try again"));
    }
    let result = unsafe {
        if add {
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ, cmd.as_ptr().cast(), (cmd.len() * 2) as u32)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME)
        }
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    if add {
        if let Err(e) = start() {
            if registered()? {
                let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) };
                if result != 0 && result != ERROR_FILE_NOT_FOUND {
                    return Err(io::Error::other(format!(
                        "{e}. Could not remove the login entry: {}",
                        io::Error::from_raw_os_error(result as i32)
                    )));
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

pub fn start() -> io::Result<()> {
    if !registered()? || active() {
        return Ok(());
    }
    // A long-lived watcher must not inherit the caller's pipes or keep
    // its working directory open. Stdio::null alone leaves other handles open.
    let exe = env::current_exe()?;
    let program: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let cwd: Vec<u16> = exe.parent().unwrap().as_os_str().encode_wide().chain([0]).collect();
    let mut args: Vec<u16> = "aheno watch".encode_utf16().chain([0]).collect();
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    let ok = unsafe {
        CreateProcessW(
            program.as_ptr(),
            args.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NO_WINDOW,
            ptr::null(),
            cwd.as_ptr(),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let child = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
    for _ in 0..50 {
        if active() {
            return Ok(());
        }
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 100) } != WAIT_TIMEOUT {
            break;
        }
    }
    Err(io::Error::other("the background guard did not start"))
}

fn held(name: &str) -> bool {
    fs::File::open(home().join(format!("{name}.lock"))).is_err_and(|e| e.raw_os_error() == Some(super::ERROR_SHARING_VIOLATION))
}

pub fn enabled() -> bool {
    active() && registered().unwrap_or(false)
}

pub fn active() -> bool {
    held("guard")
}

pub fn slow() -> bool {
    active() && held("pressure")
}

// A status check can briefly have the old lock file open for reading.
// A sharing violation alone does not mean a second watcher is running.
fn acquire_guard() -> io::Result<Option<fs::File>> {
    for _ in 0..50 {
        if let Some(lock) = try_lock("guard")? {
            return Ok(Some(lock));
        }
        if active() {
            return Ok(None);
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(io::Error::other("guard lock is still busy"))
}

pub fn watch() -> io::Result<()> {
    if !registered()? {
        return Ok(());
    }
    let Some(_guard) = acquire_guard()? else { return Ok(()) };
    let mut monitor = pressure::Monitor::default();
    let mut signal = None;
    while registered()? {
        if monitor.pressure_reason().is_some() {
            if signal.is_none() {
                signal = try_lock("pressure")?;
            }
        } else {
            signal = None;
        }
        thread::sleep(pressure::WINDOW);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn status_probe_does_not_prevent_startup() {
        const KEY: &str = "AHENO_TEST_GUARD_READER";
        if env::var_os(KEY).is_some() {
            let path = home().join("guard.lock");
            fs::File::create_new(&path).unwrap();
            let reader = fs::File::open(path).unwrap();
            let probe = thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(100));
                drop(reader);
            });
            let _guard = acquire_guard().unwrap().unwrap();
            probe.join().unwrap();
            assert!(active());
            assert!(acquire_guard().unwrap().is_none());
            return;
        }
        // Isolate AHENO_HOME from the other tests. No login entry is needed.
        let dir = env::temp_dir().join(format!("aheno-reader-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "windows::login::tests::status_probe_does_not_prevent_startup"])
            .env(KEY, "1")
            .env("AHENO_HOME", &dir)
            .status()
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
    }
}
