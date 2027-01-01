//! (probe 37u, not for joining) Processor time in milliseconds: of this process with all its threads, and of the Git processes that
//! it has waited for.

/// Of this process, threads that have ended included.
#[cfg(unix)]
pub fn own() -> f64 {
    used(libc::RUSAGE_SELF)
}

/// Of the child processes that have ended, and theirs.
#[cfg(unix)]
pub fn of_children() -> f64 {
    used(libc::RUSAGE_CHILDREN)
}

#[cfg(unix)]
fn used(who: libc::c_int) -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::getrusage(who, &mut usage) }, 0);
    let ms = |time: libc::timeval| time.tv_sec as f64 * 1e3 + time.tv_usec as f64 / 1e3;
    ms(usage.ru_utime) + ms(usage.ru_stime)
}

#[cfg(windows)]
pub fn own() -> f64 {
    of_process(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })
}

/// Of a process, whole ticks of the system (15.6 ms): only the sum of many runs says something.
#[cfg(windows)]
fn of_process(process: windows_sys::Win32::Foundation::HANDLE) -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut begun, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    let found = unsafe {
        windows_sys::Win32::System::Threading::GetProcessTimes(process, &mut begun, &mut ended, &mut kernel, &mut user)
    };
    assert_ne!(found, 0);
    let ms = |time: FILETIME| ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)) as f64 / 1e4;
    ms(kernel) + ms(user)
}

#[cfg(windows)]
static OF_CHILDREN: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

#[cfg(windows)]
pub fn of_children() -> f64 {
    *OF_CHILDREN.lock().unwrap()
}

/// A handle of our own on the child `id`, so that its times can be asked for after its end.
#[cfg(windows)]
pub struct Child(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Child {
    pub fn of(id: u32) -> Child {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        assert!(!process.is_null(), "the Git process cannot be asked for its times");
        Child(process)
    }

    pub fn ended(self) {
        *OF_CHILDREN.lock().unwrap() += of_process(self.0);
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}
