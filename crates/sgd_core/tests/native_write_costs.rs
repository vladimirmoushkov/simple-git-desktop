//! What one file costs, call by call, on the paths the switch's writer, its proof and a worktree's removal take, next
//! to the calls Git for Windows makes for the same file (`lstat` is one `GetFileAttributesExW`, `unlink` one
//! `DeleteFileW`, `open(O_CREAT|O_EXCL)` one `CreateFileW`, `fstat` one `GetFileInformationByHandle`), and Git itself
//! (`git switch`, `git clean`) on the same fixture in the same rounds. Windows only; a measurement, not a check.
//!
//! Run through the build slot with SGD_MEASURE=1: `--ignored --nocapture --exact per_file_costs_of_the_writer_calls`.
//! `SGD_COST_FILES` (3,000) files in folders of 33 for the writes and looks, `SGD_COST_DELETES` (5,000) in one folder for
//! the deletes, `SGD_COST_ROUNDS` (7) rounds, each running every variant once in a rotated order. Each result is an
//! `EVIDENCE|cost <variant> ...` line with the median microseconds a file, in all and per step.

#![cfg(windows)]
#![allow(dead_code)]

#[path = "common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Handle = *mut c_void;
const INVALID: Handle = -1isize as Handle;

#[repr(C)]
#[derive(Default)]
struct AttributeData {
    attributes: u32,
    created: [u32; 2],
    accessed: [u32; 2],
    written: [u32; 2],
    size_high: u32,
    size_low: u32,
}

#[repr(C)]
#[derive(Default)]
struct ByHandle {
    attributes: u32,
    created: [u32; 2],
    accessed: [u32; 2],
    written: [u32; 2],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[repr(C)]
#[derive(Default)]
struct BasicInfo {
    created: i64,
    accessed: i64,
    written: i64,
    changed: i64,
    attributes: u32,
}

#[repr(C)]
#[derive(Default)]
struct StandardInfo {
    allocation: i64,
    end: i64,
    links: u32,
    delete_pending: u8,
    directory: u8,
}

#[repr(C)]
#[derive(Default)]
struct NetworkOpen {
    created: i64,
    accessed: i64,
    written: i64,
    changed: i64,
    allocation: i64,
    end: i64,
    attributes: u32,
}

#[repr(C)]
struct FindData {
    attributes: u32,
    created: [u32; 2],
    accessed: [u32; 2],
    written: [u32; 2],
    size_high: u32,
    size_low: u32,
    reserved0: u32,
    reserved1: u32,
    name: [u16; 260],
    short: [u16; 14],
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: Handle,
    name: *mut UnicodeString,
    attributes: u32,
    descriptor: *mut c_void,
    quality: *mut c_void,
}

#[repr(C)]
struct IoStatus {
    status: isize,
    information: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileAttributesExW(name: *const u16, level: i32, info: *mut AttributeData) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn DeleteFileW(name: *const u16) -> i32;
    fn WriteFile(file: Handle, buffer: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetFileInformationByHandle(file: Handle, info: *mut ByHandle) -> i32;
    fn GetFileInformationByHandleEx(file: Handle, class: i32, info: *mut c_void, len: u32) -> i32;
    fn SetFileInformationByHandle(file: Handle, class: i32, info: *const c_void, len: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn FindFirstFileExW(
        name: *const u16,
        level: i32,
        data: *mut FindData,
        op: i32,
        filter: *mut c_void,
        flags: u32,
    ) -> Handle;
    fn FindNextFileW(find: Handle, data: *mut FindData) -> i32;
    fn FindClose(find: Handle) -> i32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(
        handle: *mut Handle,
        access: u32,
        attributes: *mut ObjectAttributes,
        status: *mut IoStatus,
        share: u32,
        options: u32,
    ) -> i32;
    fn NtCreateFile(
        handle: *mut Handle,
        access: u32,
        attributes: *mut ObjectAttributes,
        status: *mut IoStatus,
        allocation: *mut i64,
        file_attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        ea: *mut c_void,
        ea_length: u32,
    ) -> i32;
    fn NtQueryInformationFile(handle: Handle, status: *mut IoStatus, info: *mut c_void, len: u32, class: u32) -> i32;
    fn NtSetInformationFile(handle: Handle, status: *mut IoStatus, info: *mut c_void, len: u32, class: u32) -> i32;
    fn NtQueryFullAttributesFile(attributes: *mut ObjectAttributes, info: *mut NetworkOpen) -> i32;
    fn NtClose(handle: Handle) -> i32;
}

const DELETE: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const READ_ATTRIBUTES: u32 = 0x80;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
const LIST_DIRECTORY: u32 = 0x1;
const TRAVERSE: u32 = 0x20;
const SHARE_ALL: u32 = 7;
const SHARE_RW: u32 = 3;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const ATTRIBUTE_NORMAL: u32 = 0x80;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
// NtCreateFile options and dispositions
const NT_SYNCHRONOUS: u32 = 0x20;
const NT_NON_DIRECTORY: u32 = 0x40;
const NT_DELETE_ON_CLOSE: u32 = 0x1000;
const NT_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const NT_CREATE: u32 = 2;
const CASE_INSENSITIVE: u32 = 0x40;
// information classes
const BASIC_INFO: i32 = 0;
const STANDARD_INFO: i32 = 1;
const END_OF_FILE_INFO: i32 = 6;
const DISPOSITION_INFO_EX: i32 = 21;
const NT_NETWORK_OPEN: u32 = 34;
const NT_DISPOSITION_EX: u32 = 64;
const DISPOSE: u32 = 0x1 | 0x2 | 0x10; // delete, POSIX semantics, ignore the read-only attribute

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// One file of the fixture: its absolute path (plain and wide), the folder it is in, and its own name (wide, no nul).
struct Item {
    path: PathBuf,
    wide: Vec<u16>,
    verbatim: PathBuf,
    folder: usize,
    name: Vec<u16>,
}

fn items_in(root: &Path, relative: &[String]) -> (Vec<Item>, Vec<PathBuf>) {
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut items = Vec::new();
    for rel in relative {
        let path = root.join(rel.replace('/', "\\"));
        let folder = path.parent().unwrap().to_path_buf();
        let at = match folders.iter().position(|f| *f == folder) {
            Some(at) => at,
            None => {
                folders.push(folder);
                folders.len() - 1
            }
        };
        let name: Vec<u16> = path.file_name().unwrap().encode_wide().collect();
        items.push(Item {
            wide: wide(&path),
            verbatim: PathBuf::from(format!("\\\\?\\{}", path.display())),
            path,
            folder: at,
            name,
        });
    }
    (items, folders)
}

fn content(file: usize, version: usize) -> Vec<u8> {
    let mut text = String::new();
    for line in 0..8 {
        text.push_str(&format!(
            "file {file:05} version {version:04} line {line}: the quick brown fox jumps over the dog\n"
        ));
    }
    text.into_bytes()
}

/// The time of each step of one variant over every file.
#[derive(Default)]
struct Steps(BTreeMap<&'static str, Duration>);

impl Steps {
    fn add(&mut self, step: &'static str, since: &mut Instant) {
        let now = Instant::now();
        *self.0.entry(step).or_default() += now - *since;
        *since = now;
    }
}

fn open_folders(folders: &[PathBuf]) -> Vec<Handle> {
    folders
        .iter()
        .map(|folder| {
            let name = wide(folder);
            // SAFETY: a nul-terminated path; the handle is closed by `close_folders`.
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    LIST_DIRECTORY | TRAVERSE | SYNCHRONIZE,
                    SHARE_ALL,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(handle, INVALID, "open {}", folder.display());
            handle
        })
        .collect()
}

fn close_folders(handles: Vec<Handle>) {
    for handle in handles {
        // SAFETY: opened by `open_folders`.
        unsafe { CloseHandle(handle) };
    }
}

/// Runs `call` with object attributes naming `name` below the folder handle `root`.
fn relative<R>(root: Handle, name: &[u16], call: impl FnOnce(*mut ObjectAttributes) -> R) -> R {
    let mut buffer = name.to_vec();
    let bytes = (buffer.len() * 2) as u16;
    let mut text = UnicodeString { length: bytes, maximum: bytes, buffer: buffer.as_mut_ptr() };
    let mut attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root,
        name: &mut text,
        attributes: CASE_INSENSITIVE,
        descriptor: std::ptr::null_mut(),
        quality: std::ptr::null_mut(),
    };
    call(&mut attributes)
}

fn nt_open(root: Handle, name: &[u16], access: u32, options: u32) -> Handle {
    relative(root, name, |attributes| {
        let mut handle: Handle = std::ptr::null_mut();
        let mut status = IoStatus { status: 0, information: 0 };
        // SAFETY: every pointer is to a live local.
        let answer = unsafe { NtOpenFile(&mut handle, access, attributes, &mut status, SHARE_ALL, options) };
        assert!(answer >= 0, "NtOpenFile {answer:#x}");
        handle
    })
}

fn nt_create(root: Handle, name: &[u16]) -> Handle {
    relative(root, name, |attributes| {
        let mut handle: Handle = std::ptr::null_mut();
        let mut status = IoStatus { status: 0, information: 0 };
        // SAFETY: every pointer is to a live local.
        let answer = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_GENERIC_WRITE | READ_ATTRIBUTES, // CreateFileW adds the latter by itself
                attributes,
                &mut status,
                std::ptr::null_mut(),
                ATTRIBUTE_NORMAL,
                SHARE_RW,
                NT_CREATE,
                NT_SYNCHRONOUS | NT_NON_DIRECTORY,
                std::ptr::null_mut(),
                0,
            )
        };
        assert!(answer >= 0, "NtCreateFile {answer:#x}");
        handle
    })
}

fn nt_dispose(handle: Handle) {
    let mut flags: u32 = DISPOSE;
    let mut status = IoStatus { status: 0, information: 0 };
    // SAFETY: an open handle with DELETE access; `flags` is FILE_DISPOSITION_INFORMATION_EX.
    let answer = unsafe { NtSetInformationFile(handle, &mut status, (&raw mut flags).cast(), 4, NT_DISPOSITION_EX) };
    assert!(answer >= 0, "dispose {answer:#x}");
}

fn win_create(item: &Item) -> Handle {
    // SAFETY: a nul-terminated path.
    let handle = unsafe {
        CreateFileW(
            item.wide.as_ptr(),
            GENERIC_WRITE,
            SHARE_RW,
            std::ptr::null(),
            CREATE_NEW,
            ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(handle, INVALID, "create {}", item.path.display());
    handle
}

fn win_write_stat_close(handle: Handle, bytes: &[u8], steps: &mut Steps, t: &mut Instant) {
    let mut written = 0u32;
    // SAFETY: an open handle with write access and a live buffer.
    assert!(unsafe { WriteFile(handle, bytes.as_ptr(), bytes.len() as u32, &mut written, std::ptr::null_mut()) } != 0);
    steps.add("write", t);
    let mut info = ByHandle::default();
    // SAFETY: an open handle and a live out-parameter.
    assert!(unsafe { GetFileInformationByHandle(handle, &mut info) } != 0);
    steps.add("stat", t);
    // SAFETY: closed once.
    unsafe { CloseHandle(handle) };
    steps.add("close", t);
}

/// The variants that replace every file of the tree (the switch's writer).
fn write_variant(name: &str, items: &[Item], folders: &[PathBuf], version: usize) -> Steps {
    let mut steps = Steps::default();
    let handles = if name.contains("rel") { open_folders(folders) } else { Vec::new() };
    let mut t = Instant::now();
    if !handles.is_empty() {
        steps.add("folders", &mut t);
    }
    for (file, item) in items.iter().enumerate() {
        let bytes = content(file, version);
        t = Instant::now();
        match name {
            // today: std lstat, std remove_file, create_new, write, metadata of the handle, drop
            "write-std" => {
                let meta = std::fs::symlink_metadata(&item.path).unwrap();
                assert!(meta.is_file());
                steps.add("look", &mut t);
                std::fs::remove_file(&item.path).unwrap();
                steps.add("delete", &mut t);
                let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&item.path).unwrap();
                steps.add("create", &mut t);
                std::io::Write::write_all(&mut file, &bytes).unwrap();
                steps.add("write", &mut t);
                let _ = file.metadata().unwrap();
                steps.add("stat", &mut t);
                drop(file);
                steps.add("close", &mut t);
            }
            // Git for Windows' calls, by absolute path
            "write-git" => {
                let mut data = AttributeData::default();
                // SAFETY: a nul-terminated path and a live out-parameter.
                assert!(unsafe { GetFileAttributesExW(item.wide.as_ptr(), 0, &mut data) } != 0);
                steps.add("look", &mut t);
                // SAFETY: a nul-terminated path.
                assert!(unsafe { DeleteFileW(item.wide.as_ptr()) } != 0);
                steps.add("delete", &mut t);
                let handle = win_create(item);
                steps.add("create", &mut t);
                win_write_stat_close(handle, &bytes, &mut steps, &mut t);
            }
            // the same calls by name below a held folder handle (as Git's relative paths are opened below its current
            // folder)
            "write-git-rel" => {
                let root = handles[item.folder];
                let mut info = NetworkOpen::default();
                // SAFETY: live locals.
                let answer = relative(root, &item.name, |a| unsafe { NtQueryFullAttributesFile(a, &mut info) });
                assert!(answer >= 0);
                steps.add("look", &mut t);
                let handle = nt_open(
                    root,
                    &item.name,
                    DELETE | SYNCHRONIZE,
                    NT_SYNCHRONOUS | NT_NON_DIRECTORY | NT_OPEN_REPARSE_POINT,
                );
                nt_dispose(handle);
                // SAFETY: opened above.
                unsafe { NtClose(handle) };
                steps.add("delete", &mut t);
                let handle = nt_create(root, &item.name);
                steps.add("create", &mut t);
                win_write_stat_close(handle, &bytes, &mut steps, &mut t);
            }
            // the second look made on the handle that deletes (one open for both), by absolute path
            "write-hdel" => {
                // SAFETY: a nul-terminated path.
                let handle = unsafe {
                    CreateFileW(
                        item.wide.as_ptr(),
                        DELETE | READ_ATTRIBUTES | SYNCHRONIZE,
                        SHARE_ALL,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        OPEN_REPARSE_POINT | BACKUP_SEMANTICS,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(handle, INVALID);
                let mut basic = BasicInfo::default();
                let mut standard = StandardInfo::default();
                // SAFETY: an open handle and live out-parameters of the classes' sizes.
                unsafe {
                    assert!(GetFileInformationByHandleEx(handle, BASIC_INFO, (&raw mut basic).cast(), 40) != 0);
                    assert!(GetFileInformationByHandleEx(handle, STANDARD_INFO, (&raw mut standard).cast(), 24) != 0);
                }
                steps.add("look", &mut t);
                let flags: u32 = DISPOSE;
                // SAFETY: an open handle with DELETE access.
                assert!(
                    unsafe { SetFileInformationByHandle(handle, DISPOSITION_INFO_EX, (&raw const flags).cast(), 4) }
                        != 0
                );
                // SAFETY: closed once.
                unsafe { CloseHandle(handle) };
                steps.add("delete", &mut t);
                let handle = win_create(item);
                steps.add("create", &mut t);
                win_write_stat_close(handle, &bytes, &mut steps, &mut t);
            }
            // the same, by name below a held folder handle, the look in one call (FILE_NETWORK_OPEN_INFORMATION)
            "write-hdel-rel" => {
                let root = handles[item.folder];
                let handle = nt_open(
                    root,
                    &item.name,
                    DELETE | READ_ATTRIBUTES | SYNCHRONIZE,
                    NT_SYNCHRONOUS | NT_NON_DIRECTORY | NT_OPEN_REPARSE_POINT,
                );
                let mut info = NetworkOpen::default();
                let mut status = IoStatus { status: 0, information: 0 };
                // SAFETY: an open handle and a live out-parameter.
                let answer =
                    unsafe { NtQueryInformationFile(handle, &mut status, (&raw mut info).cast(), 56, NT_NETWORK_OPEN) };
                assert!(answer >= 0, "query {answer:#x}");
                steps.add("look", &mut t);
                nt_dispose(handle);
                // SAFETY: opened above.
                unsafe { NtClose(handle) };
                steps.add("delete", &mut t);
                let handle = nt_create(root, &item.name);
                steps.add("create", &mut t);
                win_write_stat_close(handle, &bytes, &mut steps, &mut t);
            }
            // the old file written in place: one open, its links counted, cut to nothing, written
            "write-inplace" => {
                // SAFETY: a nul-terminated path.
                let handle = unsafe {
                    CreateFileW(
                        item.wide.as_ptr(),
                        GENERIC_WRITE | READ_ATTRIBUTES,
                        SHARE_RW,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        OPEN_REPARSE_POINT,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(handle, INVALID);
                let mut basic = BasicInfo::default();
                let mut standard = StandardInfo::default();
                // SAFETY: an open handle and live out-parameters.
                unsafe {
                    assert!(GetFileInformationByHandleEx(handle, BASIC_INFO, (&raw mut basic).cast(), 40) != 0);
                    assert!(GetFileInformationByHandleEx(handle, STANDARD_INFO, (&raw mut standard).cast(), 24) != 0);
                }
                assert_eq!(standard.links, 1);
                steps.add("look", &mut t);
                let end: i64 = 0;
                // SAFETY: an open handle with write access.
                assert!(
                    unsafe { SetFileInformationByHandle(handle, END_OF_FILE_INFO, (&raw const end).cast(), 8) } != 0
                );
                steps.add("delete", &mut t);
                win_write_stat_close(handle, &bytes, &mut steps, &mut t);
            }
            other => panic!("{other}"),
        }
    }
    close_folders(handles);
    steps
}

/// The variants that only look (the proof): every file of the tree, nothing changed.
fn look_variant(name: &str, items: &[Item], folders: &[PathBuf]) -> Steps {
    let mut steps = Steps::default();
    let mut t = Instant::now();
    match name {
        "look-list" => {
            // one listing a folder, every entry's attributes, size and times from it
            let mut entries = 0usize;
            for folder in folders {
                let pattern = wide(&folder.join("*"));
                // SAFETY: zeroed plain data.
                let mut data: FindData = unsafe { std::mem::zeroed() };
                // SAFETY: a nul-terminated pattern and a live out-parameter; closed below.
                let find = unsafe { FindFirstFileExW(pattern.as_ptr(), 1, &mut data, 0, std::ptr::null_mut(), 2) };
                assert_ne!(find, INVALID);
                loop {
                    entries += 1;
                    // SAFETY: the open search.
                    if unsafe { FindNextFileW(find, &mut data) } == 0 {
                        break;
                    }
                }
                // SAFETY: opened above.
                unsafe { FindClose(find) };
            }
            assert!(entries >= items.len());
            steps.add("list", &mut t);
            return steps;
        }
        "look-std-list" => {
            for folder in folders {
                for entry in std::fs::read_dir(folder).unwrap() {
                    let entry = entry.unwrap();
                    let _ = entry.metadata().unwrap();
                }
            }
            steps.add("list", &mut t);
            return steps;
        }
        _ => {}
    }
    let handles = if name.contains("rel") { open_folders(folders) } else { Vec::new() };
    if !handles.is_empty() {
        steps.add("folders", &mut t);
    }
    for item in items {
        t = Instant::now();
        match name {
            // today's proof: the look, the stat check's own look, the delete-access open
            "proof-std" => {
                let _ = std::fs::symlink_metadata(&item.path).unwrap();
                steps.add("look", &mut t);
                let _ = std::fs::symlink_metadata(&item.path).unwrap();
                steps.add("stat-check", &mut t);
                let _ = std::fs::OpenOptions::new()
                    .access_mode(DELETE)
                    .share_mode(SHARE_ALL)
                    .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
                    .open(&item.path)
                    .unwrap();
                steps.add("can-replace", &mut t);
            }
            "lstat-std" => {
                let _ = std::fs::symlink_metadata(&item.path).unwrap();
                steps.add("look", &mut t);
            }
            "lstat-git" => {
                let mut data = AttributeData::default();
                // SAFETY: a nul-terminated path and a live out-parameter.
                assert!(unsafe { GetFileAttributesExW(item.wide.as_ptr(), 0, &mut data) } != 0);
                steps.add("look", &mut t);
            }
            "lstat-rel" => {
                let mut info = NetworkOpen::default();
                // SAFETY: live locals.
                let answer =
                    relative(handles[item.folder], &item.name, |a| unsafe { NtQueryFullAttributesFile(a, &mut info) });
                assert!(answer >= 0);
                steps.add("look", &mut t);
            }
            // the look by GetFileAttributesExW (the stat check reuses it) and the delete-access open
            "proof-gafex" => {
                let mut data = AttributeData::default();
                // SAFETY: as above.
                assert!(unsafe { GetFileAttributesExW(item.wide.as_ptr(), 0, &mut data) } != 0);
                steps.add("look", &mut t);
                // SAFETY: a nul-terminated path; closed below.
                let handle = unsafe {
                    CreateFileW(
                        item.wide.as_ptr(),
                        DELETE,
                        SHARE_ALL,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        OPEN_REPARSE_POINT | BACKUP_SEMANTICS,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(handle, INVALID);
                // SAFETY: opened above.
                unsafe { CloseHandle(handle) };
                steps.add("can-replace", &mut t);
            }
            // one open with delete access answers both: the look from the handle
            "proof-merged" => {
                // SAFETY: a nul-terminated path; closed below.
                let handle = unsafe {
                    CreateFileW(
                        item.wide.as_ptr(),
                        DELETE | READ_ATTRIBUTES | SYNCHRONIZE,
                        SHARE_ALL,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        OPEN_REPARSE_POINT | BACKUP_SEMANTICS,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(handle, INVALID);
                let mut basic = BasicInfo::default();
                let mut standard = StandardInfo::default();
                // SAFETY: an open handle and live out-parameters.
                unsafe {
                    assert!(GetFileInformationByHandleEx(handle, BASIC_INFO, (&raw mut basic).cast(), 40) != 0);
                    assert!(GetFileInformationByHandleEx(handle, STANDARD_INFO, (&raw mut standard).cast(), 24) != 0);
                    CloseHandle(handle);
                }
                steps.add("look+can-replace", &mut t);
            }
            "proof-merged-rel" => {
                let handle = nt_open(
                    handles[item.folder],
                    &item.name,
                    DELETE | READ_ATTRIBUTES | SYNCHRONIZE,
                    NT_SYNCHRONOUS | NT_NON_DIRECTORY | NT_OPEN_REPARSE_POINT,
                );
                let mut info = NetworkOpen::default();
                let mut status = IoStatus { status: 0, information: 0 };
                // SAFETY: an open handle and a live out-parameter.
                unsafe {
                    assert!(
                        NtQueryInformationFile(handle, &mut status, (&raw mut info).cast(), 56, NT_NETWORK_OPEN) >= 0
                    );
                    NtClose(handle);
                }
                steps.add("look+can-replace", &mut t);
            }
            other => panic!("{other}"),
        }
    }
    close_folders(handles);
    steps
}

/// The variants that delete every file of one big folder (a worktree's ignored files).
fn delete_variant(name: &str, items: &[Item], folders: &[PathBuf]) -> Steps {
    let mut steps = Steps::default();
    let handles = if name.contains("rel") { open_folders(folders) } else { Vec::new() };
    let mut t = Instant::now();
    if !handles.is_empty() {
        steps.add("folders", &mut t);
    }
    for item in items {
        t = Instant::now();
        match name {
            // the pinned walk today: std::fs::remove_file on the `\\?\` path
            "delete-std" => {
                std::fs::remove_file(&item.verbatim).unwrap();
                steps.add("delete", &mut t);
            }
            "delete-win" => {
                // SAFETY: a nul-terminated path.
                assert!(unsafe { DeleteFileW(item.wide.as_ptr()) } != 0);
                steps.add("delete", &mut t);
            }
            // as Git removes a folder's files: lstat, then unlink
            "delete-git" => {
                let mut data = AttributeData::default();
                // SAFETY: as above.
                assert!(unsafe { GetFileAttributesExW(item.wide.as_ptr(), 0, &mut data) } != 0);
                steps.add("look", &mut t);
                // SAFETY: a nul-terminated path.
                assert!(unsafe { DeleteFileW(item.wide.as_ptr()) } != 0);
                steps.add("delete", &mut t);
            }
            // by name below the held folder: open, POSIX delete, close
            "delete-rel" => {
                let handle = nt_open(
                    handles[item.folder],
                    &item.name,
                    DELETE | SYNCHRONIZE,
                    NT_SYNCHRONOUS | NT_NON_DIRECTORY | NT_OPEN_REPARSE_POINT,
                );
                nt_dispose(handle);
                // SAFETY: opened above.
                unsafe { NtClose(handle) };
                steps.add("delete", &mut t);
            }
            // by name below the held folder: open with delete-on-close, close
            "delete-rel-onclose" => {
                let handle = nt_open(
                    handles[item.folder],
                    &item.name,
                    DELETE,
                    NT_NON_DIRECTORY | NT_OPEN_REPARSE_POINT | NT_DELETE_ON_CLOSE,
                );
                // SAFETY: opened above.
                unsafe { NtClose(handle) };
                steps.add("delete", &mut t);
            }
            other => panic!("{other}"),
        }
    }
    close_folders(handles);
    steps
}

fn make_files(items: &[Item], version: usize) {
    for (file, item) in items.iter().enumerate() {
        std::fs::write(&item.path, content(file, version)).unwrap();
    }
}

fn git(repo: &Path, args: &[&str]) -> Duration {
    let started = Instant::now();
    let mut command = common::command();
    command.arg("-C").arg(repo).args(args).envs(common::as_installed::variables().iter().cloned());
    let out = command.output().unwrap();
    let took = started.elapsed();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    took
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn per_file_costs_of_the_writer_calls() {
    let files = env_usize("SGD_COST_FILES", 3000);
    let deletes = env_usize("SGD_COST_DELETES", 5000);
    let rounds = env_usize("SGD_COST_ROUNDS", 7);
    let sb = common::Sandbox::new("speed-costs");
    let relative: Vec<String> =
        (0..files).map(|f| format!("dir{:03}/sub{}/file{:05}.txt", f / 100, f % 3, f)).collect();
    // the tree the write and look variants work on
    let tree = sb.path(&["tree"]);
    let (items, folders) = items_in(&tree, &relative);
    for folder in &folders {
        std::fs::create_dir_all(folder).unwrap();
    }
    make_files(&items, 0);
    // one big folder for the deletes
    let del_names: Vec<String> = (0..deletes).map(|f| format!("ign/f{f:05}.txt")).collect();
    let del_root = sb.path(&["del"]);
    let (del_items, del_folders) = items_in(&del_root, &del_names);
    std::fs::create_dir_all(&del_folders[0]).unwrap();
    // Git on the same shapes: a repository whose branches differ in every file (`all`) or in ten (`few`), and one whose
    // ignored folder `git clean` empties
    let repo = sb.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    let (repo_items, _) = items_in(&repo, &relative);
    for item in &repo_items {
        std::fs::create_dir_all(item.path.parent().unwrap()).unwrap();
    }
    make_files(&repo_items, 0);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    for (branch, count) in [("all", files), ("few", 10)] {
        git(&repo, &["switch", "-q", "-c", branch, "main"]);
        for (file, item) in repo_items.iter().enumerate().take(count) {
            std::fs::write(&item.path, content(file, 1)).unwrap();
        }
        git(&repo, &["commit", "-qam", branch]);
        git(&repo, &["switch", "-q", "main"]);
    }
    let clean_repo = sb.path(&["clean"]);
    std::fs::create_dir_all(&clean_repo).unwrap();
    git(&clean_repo, &["init", "-q", "--initial-branch=main"]);
    let (clean_items, clean_folders) = items_in(&clean_repo, &del_names);
    std::fs::create_dir_all(&clean_folders[0]).unwrap();
    git(&repo, &["status", "--porcelain"]);

    let writes = ["write-std", "write-git", "write-git-rel", "write-hdel", "write-hdel-rel", "write-inplace"];
    let looks = [
        "proof-std",
        "proof-gafex",
        "proof-merged",
        "proof-merged-rel",
        "lstat-std",
        "lstat-git",
        "lstat-rel",
        "look-list",
        "look-std-list",
    ];
    let removes = ["delete-std", "delete-win", "delete-git", "delete-rel", "delete-rel-onclose"];
    let mut variants: Vec<&str> = Vec::new();
    variants.extend(writes);
    variants.extend(looks);
    variants.extend(removes);
    variants.extend(["git-switch", "git-clean"]);
    let mut results: BTreeMap<String, Vec<BTreeMap<&'static str, f64>>> = BTreeMap::new();
    let mut version = 2;
    for round in 0..rounds {
        let mut order = variants.clone();
        order.rotate_left(round % variants.len());
        if round % 2 == 1 {
            order.reverse();
        }
        for variant in order {
            let (steps, count) = if writes.contains(&variant) {
                version += 1;
                (write_variant(variant, &items, &folders, version), files)
            } else if looks.contains(&variant) {
                (look_variant(variant, &items, &folders), files)
            } else if removes.contains(&variant) {
                make_files(&del_items, round);
                std::thread::sleep(Duration::from_millis(300));
                (delete_variant(variant, &del_items, &del_folders), deletes)
            } else if variant == "git-switch" {
                // Git's cost a file: (all - few) / files, each the mean of going there and back
                let all = (git(&repo, &["switch", "-q", "all"]) + git(&repo, &["switch", "-q", "main"])) / 2;
                let few = (git(&repo, &["switch", "-q", "few"]) + git(&repo, &["switch", "-q", "main"])) / 2;
                let mut steps = Steps::default();
                steps.0.insert("all", all);
                steps.0.insert("few", few);
                steps.0.insert("per-file", all.saturating_sub(few));
                (steps, files)
            } else {
                std::fs::create_dir_all(&clean_folders[0]).unwrap();
                make_files(&clean_items, round);
                std::thread::sleep(Duration::from_millis(300));
                let mut steps = Steps::default();
                steps.0.insert("clean", git(&clean_repo, &["clean", "-fdxq"]));
                (steps, deletes)
            };
            let mut per_file: BTreeMap<&'static str, f64> = BTreeMap::new();
            let mut total = 0.0;
            for (step, took) in &steps.0 {
                let micros = took.as_secs_f64() * 1e6 / count as f64;
                if !matches!(*step, "all" | "few") {
                    total += micros;
                }
                per_file.insert(step, micros);
            }
            per_file.insert("total", total);
            results.entry(variant.to_string()).or_default().push(per_file);
        }
    }
    // Git's own phases for one switch of every file (trace2's regions), once the rounds are done
    let trace = sb.path(&["trace2.txt"]);
    for target in ["all", "main"] {
        let _ = std::fs::remove_file(&trace);
        let out = common::command()
            .arg("-C")
            .arg(&repo)
            .args(["switch", "-q", target])
            .env("GIT_TRACE2_PERF", &trace)
            .envs(common::as_installed::variables().iter().cloned())
            .output()
            .unwrap();
        assert!(out.status.success());
        let text = std::fs::read_to_string(&trace).unwrap_or_default();
        for line in text.lines().filter(|l| l.contains("region_leave") || l.contains("| exit ")) {
            let fields: Vec<&str> = line.split('|').map(str::trim).collect();
            // the label only: the last field may name a path of this machine
            let joined = fields[3..].join(" ");
            let words: Vec<&str> =
                joined.split_whitespace().filter(|w| !w.contains(":/") && !w.contains('\\')).collect();
            common_evidence("git-trace2", format!("to={target} {}", words.join(" ")));
        }
    }
    for variant in &variants {
        let runs = &results[*variant];
        let steps: Vec<&'static str> = runs[0].keys().copied().collect();
        let parts: Vec<String> = steps
            .iter()
            .filter(|s| **s != "total")
            .map(|step| format!("{step}={:.1}", median(runs.iter().map(|r| r[step]).collect())))
            .collect();
        let totals: Vec<String> = runs.iter().map(|r| format!("{:.0}", r["total"])).collect();
        common_evidence(
            &format!("cost {variant}"),
            format!(
                "us_per_file={:.1}; {}; rounds [{}]",
                median(runs.iter().map(|r| r["total"]).collect()),
                parts.join(" "),
                totals.join(" ")
            ),
        );
    }
}

fn common_evidence(name: &str, detail: String) {
    println!("EVIDENCE|{name}|{detail}");
}
