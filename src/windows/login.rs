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
            let _ = configure(false);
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

pub fn watch() -> io::Result<()> {
    if !registered()? {
        return Ok(());
    }
    let Some(_guard) = try_lock("guard")? else { return Ok(()) };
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
