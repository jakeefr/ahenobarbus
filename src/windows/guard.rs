//! A private job for this invocation. Children inherit membership at creation,
//! so even a compiler launched immediately by a shell is covered.
use super::{display, login, pressure::WINDOW};
use std::{
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JobObjectCpuRateControlInformation,
            SetInformationJobObject, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION as Rate, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
            JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        },
        Threading::{GetCurrentProcess, WaitForSingleObject, CREATE_NO_WINDOW},
    },
};

pub struct Guard {
    job: OwnedHandle,
    cap: u32,
}

impl Guard {
    fn new() -> io::Result<Self> {
        // Unnamed, non-inheritable handle. No kill-on-close or memory limits.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { job: unsafe { OwnedHandle::from_raw_handle(raw) }, cap: 0 })
    }

    pub fn attach() -> io::Result<Self> {
        let guard = Self::new()?;
        if unsafe { AssignProcessToJobObject(guard.job.as_raw_handle(), GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(guard)
    }

    fn limit(&mut self, cap: u32) -> io::Result<()> {
        if cap == self.cap {
            return Ok(());
        }
        let mut rate = Rate::default();
        if cap != 0 {
            rate.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            rate.Anonymous.CpuRate = cap; // hundredths of a percent
        }
        let ok = unsafe {
            SetInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                ptr::from_ref(&rate).cast(),
                size_of::<Rate>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.cap = cap;
        if !cfg!(test) {
            if cap == 0 {
                display::record("CPU cap released");
            } else {
                display::record(&format!("CPU capped at {:.2}% under pressure", cap as f64 / 100.0));
            }
        }
        Ok(())
    }

    // Give just the keeper a handle before launching the user's command.
    // The wrapper is single threaded here. The command must never inherit it.
    pub fn keeper(&self) -> io::Result<Child> {
        let handle = self.job.as_raw_handle();
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("release-on-exit")
            .arg((handle as usize).to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let child = command.spawn();
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut child = child?;
        let mut ready = [0];
        child.stdout.take().unwrap().read_exact(&mut ready)?;
        if ready != [1] {
            return Err(io::Error::other("keeper failed to start"));
        }
        Ok(child)
    }

    pub fn watch(&mut self, child: &Child, keeper: &mut Child) -> io::Result<()> {
        let mut calm_since = None;
        let ticket = super::rest::Ticket::register().ok();
        let mut critical = 0;
        let mut reported = false;
        loop {
            // The cap itself can bring CPU use below the recovery threshold.
            // Give other apps a few seconds before trying full speed again.
            if !login::active() || keeper.try_wait()?.is_some() {
                return self.limit(0);
            }
            let slow = login::slow();
            let (jobs, newest) =
                if slow || self.cap != 0 { ticket.as_ref().map_or((1, false), super::rest::Ticket::peers) } else { (1, false) };
            if slow {
                calm_since = None;
                self.limit((5000 / jobs).max(1))?;
            } else if self.cap != 0 && calm_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5) {
                self.limit(0)?;
            }
            // Slow first. After four critical readings, rest only
            // the newest of several jobs for one sample, then check again.
            critical = if self.cap != 0 && super::free_percent().is_some_and(|n| n <= 5) { critical + 1 } else { 0 };
            let mut pause = None;
            if critical >= 4 {
                critical = 0;
                if newest {
                    pause = super::rest::pause(child);
                }
            }
            let result = unsafe { WaitForSingleObject(child.as_raw_handle(), WINDOW.as_millis() as u32) };
            let rested = pause.is_some();
            drop(pause);
            if rested && !reported {
                display::record("briefly paused the newest job at 5% or less free memory");
                reported = true;
            }
            match result {
                WAIT_OBJECT_0 => return self.limit(0),
                WAIT_TIMEOUT => (),
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }
}

// If the wrapper crashes, Windows closes its end of the pipe. The keeper
// belongs to the very same job and can only remove a cap from that job.
pub fn release_on_exit(value: &str) -> io::Result<()> {
    let raw = value.parse::<usize>().map_err(|_| io::Error::other("invalid job handle"))? as HANDLE;
    let mut member = 0;
    if raw.is_null() || unsafe { IsProcessInJob(GetCurrentProcess(), raw, &mut member) } == 0 || member == 0 {
        return Err(io::Error::other("not a member of this job"));
    }
    io::stdout().write_all(&[1])?;
    io::stdout().flush()?;
    let _ = io::stdin().read(&mut [0]);
    let rate = Rate::default();
    unsafe {
        SetInformationJobObject(raw, JobObjectCpuRateControlInformation, ptr::from_ref(&rate).cast(), size_of::<Rate>() as u32);
    }
    Ok(())
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.limit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;

    #[test]
    fn windows_applies_and_clears_the_cap_on_an_empty_job() {
        let mut guard = Guard::new().unwrap();
        for cap in [5000, 2500, 1666, 5000, 0] {
            guard.limit(cap).unwrap();
            let mut rate = Rate::default();
            let ok = unsafe {
                QueryInformationJobObject(
                    guard.job.as_raw_handle(),
                    JobObjectCpuRateControlInformation,
                    ptr::from_mut(&mut rate).cast(),
                    size_of::<Rate>() as u32,
                    ptr::null_mut(),
                )
            };
            assert_ne!(ok, 0);
            assert_eq!(rate.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP != 0, cap != 0);
            if cap != 0 {
                assert_eq!(unsafe { rate.Anonymous.CpuRate }, cap);
            }
        }
    }
}
