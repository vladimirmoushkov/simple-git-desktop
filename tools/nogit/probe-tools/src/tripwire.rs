//! The tripwire: a stand-in `git` (built as `git.exe` on Windows). It appends one line to a log (its command line, its
//! parent's process ID and the time) and exits 1, so a caller that needed Git gets an error and the gate learns that
//! somebody tried. Nothing else: it never runs the real Git and never touches a repository.
//!
//! The log is `$SGD_TRIPWIRE_LOG`, or `tripwire.log` next to this executable.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
fn parent_process_id() -> Option<u32> {
    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        priority_class_base: i32,
        flags: u32,
        exe_file: [u16; 260],
    }
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 2;
    let own = std::process::id();
    // SAFETY: plain Win32 calls with a correctly sized, zero-initialised entry; the snapshot is closed before return.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == -1 {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.process_id == own {
                found = Some(entry.parent_process_id);
                break;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(unix)]
fn parent_process_id() -> Option<u32> {
    Some(std::os::unix::process::parent_id())
}

fn main() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let exe = std::env::current_exe().unwrap_or_default();
    let log = std::env::var_os("SGD_TRIPWIRE_LOG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| exe.with_file_name("tripwire.log"));
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let line = format!(
        "utc_ms={now}\tpid={}\tppid={}\texe={}\tcwd={}\targs={:?}\n",
        std::process::id(),
        parent_process_id().map_or("?".to_string(), |p| p.to_string()),
        exe.display(),
        std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default(),
        args
    );
    // One write call on an append-mode handle: concurrent tripwires do not interleave their lines.
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let _ = file.write_all(line.as_bytes());
    }
    eprintln!("tripwire: a Git launch was attempted ({})", args.join(" "));
    std::process::exit(1);
}
