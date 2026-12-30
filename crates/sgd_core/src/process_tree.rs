//! The processes that a program of ours started, on Windows: to end a hook with everything it started, and to know what asks
//! for a passphrase.

/// A process the library started: its ID and its start time (an operating system value; 0 where unknown), so that a
/// reused ID is never mistaken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Member {
    pub id: u32,
    pub started: u64,
}

/// The start time of a process that was just started (see [`Member`]).
pub(crate) fn member(id: u32) -> Member {
    Member { id, started: os::start_time(id).unwrap_or(0) }
}

/// The processes that `root` started, and those they started, without the programs named in `spared` (lower case) and
/// what these started. None when `root` has ended.
pub(crate) fn descendants_except(root: Member, spared: &[&str]) -> Vec<Member> {
    os::descendants_except(root, spared).unwrap_or_default()
}

/// The process that started this one. (It may have ended: its number is known all the same.)
pub(crate) fn parent(id: u32) -> Option<u32> {
    os::parent(id)
}

/// Ends one process, if it is still the one that was seen.
pub(crate) fn kill_one(member: Member) {
    os::kill(member);
}

mod os {
    use super::Member;
    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;

    type Handle = *mut c_void;

    #[repr(C)]
    struct ProcessEntry {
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

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> Handle;
        fn GetProcessTimes(
            process: Handle,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    /// FILETIME units are 100 ns; C# compares start times within a millisecond.
    const SAME_START: u64 = 10_000;

    /// parent ID -> child IDs from a snapshot of the running processes, without the programs named in `spared`.
    fn children(spared: &[&str]) -> Option<HashMap<u32, Vec<u32>>> {
        // SAFETY: plain Win32 calls on a snapshot handle that is closed before returning; `entry` is a valid,
        // correctly sized `PROCESSENTRY32W`.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot as isize == -1 {
                return None;
            }
            let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = size_of::<ProcessEntry>() as u32;
            if Process32FirstW(snapshot, &mut entry) != 0 {
                loop {
                    let end = entry.exe_file.iter().position(|unit| *unit == 0).unwrap_or(entry.exe_file.len());
                    let lower = |unit: &u16| u8::try_from(*unit).map_or(*unit, |unit| unit.to_ascii_lowercase().into());
                    let is_named = |name: &&str| entry.exe_file[..end].iter().map(lower).eq(name.encode_utf16());
                    if !spared.iter().any(is_named) {
                        map.entry(entry.parent_process_id).or_default().push(entry.process_id);
                    }
                    if Process32NextW(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            Some(map)
        }
    }

    pub fn parent(id: u32) -> Option<u32> {
        children(&[])?.into_iter().find_map(|(parent, children)| children.contains(&id).then_some(parent))
    }

    pub fn start_time(id: u32) -> Option<u64> {
        // SAFETY: the handle is closed before returning; the out-parameters are valid for writes.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if handle.is_null() {
                return None;
            }
            let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
            let ok = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0;
            CloseHandle(handle);
            ok.then_some(created)
        }
    }

    pub fn descendants_except(root: Member, spared: &[&str]) -> Option<Vec<Member>> {
        let children = children(spared)?;
        let Some(root_start) = start_time(root.id) else { return Some(Vec::new()) };
        let mut result = Vec::new();
        let mut pending = VecDeque::from([root.id]);
        let mut seen = std::collections::HashSet::from([root.id]);
        while let Some(parent) = pending.pop_front() {
            for &id in children.get(&parent).into_iter().flatten() {
                if !seen.insert(id) {
                    continue;
                }
                let Some(started) = start_time(id) else { continue };
                // A child is never older than the process that started it (guards against reused parent IDs).
                if started < root_start {
                    continue;
                }
                result.push(Member { id, started });
                pending.push_back(id);
            }
        }
        Some(result)
    }

    /// Ends one process when it still is the one that was seen (same start time).
    pub fn kill_verified(member: Member) {
        // SAFETY: the handle is closed before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, member.id);
            if handle.is_null() {
                return;
            }
            let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
            if GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0
                && created.abs_diff(member.started) < SAME_START
            {
                TerminateProcess(handle, 1);
            }
            CloseHandle(handle);
        }
    }

    /// Ends the program this library started. Its start time is checked like any member's; when it could not be
    /// read at start (`started` 0), the process is ended by ID all the same: it is our own child, whose handle the
    /// runner still holds, so Windows cannot have given its ID to another process.
    pub fn kill(member: Member) {
        if member.started != 0 {
            kill_verified(member);
            return;
        }
        // SAFETY: the handle is closed before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, member.id);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}
