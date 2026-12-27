//! A private job for this invocation. Children inherit membership at creation,
//! so even a compiler launched immediately by a shell is covered.
use super::pressure::{Monitor, WINDOW};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectCpuRateControlInformation, SetInformationJobObject,
            JOBOBJECT_CPU_RATE_CONTROL_INFORMATION as Rate, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
            JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        },
        Threading::{GetCurrentProcess, WaitForSingleObject},
    },
};

pub struct Guard {
    job: OwnedHandle,
    limited: bool,
}

impl Guard {
    fn new() -> io::Result<Self> {
        // Unnamed, non-inheritable handle. No kill-on-close or memory limits.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { job: unsafe { OwnedHandle::from_raw_handle(raw) }, limited: false })
    }

    pub fn attach() -> io::Result<Self> {
        let guard = Self::new()?;
        if unsafe { AssignProcessToJobObject(guard.job.as_raw_handle(), GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(guard)
    }

    fn limit(&mut self, on: bool) -> io::Result<()> {
        if on == self.limited {
            return Ok(());
        }
        let mut rate = Rate::default();
        if on {
            rate.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            rate.Anonymous.CpuRate = 5000; // hundredths of a percent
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
        self.limited = on;
        Ok(())
    }

    pub fn watch(&mut self, child: &Child) -> io::Result<()> {
        let mut monitor = Monitor::default();
        let mut calm_since = None;
        loop {
            // The cap itself can bring CPU use below the recovery threshold.
            // Give other apps a few seconds before trying full speed again.
            if monitor.pressured() {
                calm_since = None;
                self.limit(true)?;
            } else if self.limited && calm_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5) {
                self.limit(false)?;
            }
            match unsafe { WaitForSingleObject(child.as_raw_handle(), WINDOW.as_millis() as u32) } {
                WAIT_OBJECT_0 => return self.limit(false),
                WAIT_TIMEOUT => (),
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.limit(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;

    #[test]
    fn windows_applies_and_clears_the_cap_on_an_empty_job() {
        let mut guard = Guard::new().unwrap();
        for on in [true, false] {
            guard.limit(on).unwrap();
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
            assert_eq!(rate.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP != 0, on);
            if on {
                assert_eq!(unsafe { rate.Anonymous.CpuRate }, 5000);
            }
        }
    }
}
