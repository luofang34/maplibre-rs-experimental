//! CPU time and memory of this process, as the operating system counts them.

use std::{io, time::Duration};

/// User and kernel time of every thread the process has run so far.
pub fn cpu_time() -> io::Result<Duration> {
    counters::cpu_time()
}

/// The most physical memory the process has held since it started, or `None` where the system
/// does not tell.
pub fn peak_memory_bytes() -> Option<u64> {
    counters::peak_memory_bytes()
}

/// Physical memory the process holds now, in MiB, or `None` where the system does not tell.
pub fn resident_mib() -> Option<f64> {
    counters::resident_mib()
}

/// The larger of two measurements; one that was not measured does not count.
pub fn larger_mib(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// A measurement with one decimal, or `n/a` without one.
pub fn mib_text(mib: Option<f64>) -> String {
    mib.map_or_else(|| "n/a".to_owned(), |mib| format!("{mib:.1}"))
}

#[cfg(windows)]
mod counters {
    #![expect(
        unsafe_code,
        reason = "the process counters of Windows have no safe interface"
    )]

    use std::{io, time::Duration};

    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };

    pub fn cpu_time() -> io::Result<Duration> {
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: the handle of the current process is always valid, and each pointer is to a
        // local that outlives the call.
        let done = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(duration(kernel) + duration(user))
    }

    /// A `FILETIME` counts 100 ns steps.
    fn duration(time: FILETIME) -> Duration {
        let steps = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        Duration::from_nanos(steps.saturating_mul(100))
    }

    fn memory() -> Option<PROCESS_MEMORY_COUNTERS> {
        let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..PROCESS_MEMORY_COUNTERS::default()
        };
        // SAFETY: the handle of the current process is always valid, and `size` is the size of
        // the structure the pointer leads to.
        let done = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        (done != 0).then_some(counters)
    }

    pub fn peak_memory_bytes() -> Option<u64> {
        u64::try_from(memory()?.PeakWorkingSetSize).ok()
    }

    pub fn resident_mib() -> Option<f64> {
        Some(memory()?.WorkingSetSize as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(unix)]
mod counters {
    #![expect(
        unsafe_code,
        reason = "the process clock of POSIX has no safe interface"
    )]

    use std::{io, process::Command, time::Duration};

    pub fn cpu_time() -> io::Result<Duration> {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the pointer is to a local that outlives the call.
        if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let seconds = u64::try_from(time.tv_sec).map_err(io::Error::other)?;
        let nanoseconds = u32::try_from(time.tv_nsec).map_err(io::Error::other)?;
        Ok(Duration::new(seconds, nanoseconds))
    }

    /// `VmHWM` of `/proc/self/status`, which counts in KiB.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn peak_memory_bytes() -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    }

    /// `ru_maxrss`, which Apple systems count in bytes.
    #[cfg(target_vendor = "apple")]
    pub fn peak_memory_bytes() -> Option<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: the pointer is to a local that outlives the call, and every bit pattern of
        // zeroes is a valid `rusage`, so it is initialized whether the call succeeds or not.
        let (done, usage) = unsafe {
            let done = libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
            (done, usage.assume_init())
        };
        (done == 0).then(|| u64::try_from(usage.ru_maxrss).ok())?
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    pub fn peak_memory_bytes() -> Option<u64> {
        None
    }

    pub fn resident_mib() -> Option<f64> {
        let pid = std::process::id().to_string();
        let output = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()?;
        let kib: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .ok()?;
        Some(kib / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_and_memory_of_this_process_are_measured() {
        let before = cpu_time().expect("process CPU time");
        let started = std::time::Instant::now();
        // The clock moves in steps, of 15.625 ms on Windows, and a busy machine shares its time.
        while cpu_time().expect("process CPU time") == before {
            assert!(started.elapsed() < Duration::from_secs(30));
        }
        assert!(cpu_time().expect("process CPU time") > before);
        let resident = resident_mib();
        if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            let peak = peak_memory_bytes().expect("peak memory");
            assert!(peak > 1024 * 1024, "{peak}");
        }
        if let Some(resident) = resident {
            assert!(resident > 1.0, "{resident}");
        }
    }

    #[test]
    fn a_missing_measurement_is_not_zero() {
        assert_eq!(larger_mib(None, None), None);
        assert_eq!(larger_mib(None, Some(2.0)), Some(2.0));
        assert_eq!(larger_mib(Some(3.0), Some(2.0)), Some(3.0));
        assert_eq!(mib_text(None), "n/a");
        assert_eq!(mib_text(Some(1.25)), "1.2");
    }
}
