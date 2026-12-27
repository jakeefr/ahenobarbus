//! Last resort, only for our own direct child. Never suspend individual threads.
//! A Windows 11 process state object undoes its change when its last handle closes.
//! Older systems and unsupported configurations keep the CPU limit alone.
use std::{
    ffi::c_void,
    fs, io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::Child,
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    core::{s, w},
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE,
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    },
};

pub struct Ticket {
    _file: fs::File,
    name: String,
}

impl Ticket {
    pub fn register() -> io::Result<Self> {
        let dir = super::home().join("running");
        fs::create_dir_all(&dir)?;
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let name = format!("{time:032}-{}", std::process::id());
        let file =
            fs::OpenOptions::new().write(true).create_new(true).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(dir.join(&name))?;
        Ok(Self { _file: file, name })
    }

    pub fn newest(&self) -> bool {
        let Ok(entries) = fs::read_dir(super::home().join("running")) else { return false };
        let names: Vec<_> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.len() > 1 && names.iter().max() == Some(&self.name)
    }
}

pub fn pause(child: &Child) -> Option<OwnedHandle> {
    type Create = unsafe extern "system" fn(*mut HANDLE, u32, *const c_void, HANDLE, u32) -> i32;
    type Change = unsafe extern "system" fn(HANDLE, HANDLE, u32, *const c_void, usize, u32) -> i32;
    // Optional native API. No fallback to an unbalanced suspend/resume pair.
    unsafe {
        let module = GetModuleHandleW(w!("ntdll.dll"));
        if module.is_null() {
            return None;
        }
        let create = std::mem::transmute::<unsafe extern "system" fn() -> isize, Create>(GetProcAddress(
            module,
            s!("NtCreateProcessStateChange"),
        )?);
        let change = std::mem::transmute::<unsafe extern "system" fn() -> isize, Change>(GetProcAddress(
            module,
            s!("NtChangeProcessState"),
        )?);
        let mut raw = ptr::null_mut();
        if create(&mut raw, 1, ptr::null(), child.as_raw_handle(), 0) < 0 || raw.is_null() {
            return None;
        }
        let state = OwnedHandle::from_raw_handle(raw);
        (change(raw, child.as_raw_handle(), 0, ptr::null(), 0, 0) >= 0).then_some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    #[test]
    fn releasing_the_state_handle_lets_the_child_finish() {
        let mut child = Command::new("sort.exe").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let Some(state) = pause(&child) else {
            eprintln!("no state change support here");
            assert!(child.wait().unwrap().success());
            return;
        };
        drop(child.stdin.take());
        thread::sleep(Duration::from_millis(150));
        assert!(child.try_wait().unwrap().is_none());
        drop(state);
        for _ in 0..100 {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("the test job did not continue");
    }
}

#[cfg(test)]
mod recovery {
    use super::*;
    use std::{
        env, fs,
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    #[test]
    fn owner_exit_releases_the_pause() {
        const KEY: &str = "AHENO_UNIT_REST_DIR";
        if let Some(dir) = env::var_os(KEY) {
            use std::io::Write;
            let output = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .share_mode(0)
                .open(std::path::PathBuf::from(dir).join("finished"))
                .unwrap();
            let mut child = Command::new("sort.exe").stdout(output).stdin(Stdio::piped()).spawn().unwrap();
            child.stdin.as_mut().unwrap().write_all(b"done\r\n").unwrap();
            let Some(_state) = pause(&child) else {
                drop(child.stdin.take());
                child.wait().unwrap();
                std::process::exit(77)
            };
            drop(child.stdin.take());
            thread::sleep(Duration::from_millis(120));
            assert!(child.try_wait().unwrap().is_none());
            // Exit without any Rust destructors running.
            std::process::exit(21);
        }
        let dir = env::temp_dir().join(format!("aheno-recovery-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "windows::rest::recovery::owner_exit_releases_the_pause"])
            .env(KEY, &dir)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        if status.code() != Some(77) {
            assert_eq!(status.code(), Some(21));
            for _ in 0..100 {
                if fs::read(dir.join("finished")).is_ok_and(|v| v.starts_with(b"done")) {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
            assert!(fs::read(dir.join("finished")).unwrap().starts_with(b"done"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
