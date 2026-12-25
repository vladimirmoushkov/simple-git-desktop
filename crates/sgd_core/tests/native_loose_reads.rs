//! libgit2 reads loose objects without the lock of the object database (patch 74), so that threads can do it at the same time.
//! What must not change: an object that is there is found, also when the list of places grows meanwhile or another program
//! packs, replaces and removes the files, and what was read is the object of its name.

#[path = "native_transport/harness.rs"]
mod harness;

use git2::Oid;
use harness::{Scratch, oracle_command, run_git, serial};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering::SeqCst};

/// (opaque here: only pointers to them are used)
enum GitOdb {}
enum GitObject {}
enum GitBackend {}

const NOT_FOUND: c_int = -3;
const SHA1: c_int = 1;
const BLOB: c_int = 3;

unsafe extern "C" {
    /// Called by a read after it let go of the lock (`odb.c`).
    static mut git_odb__on_read_without_lock: Option<extern "C" fn(*mut GitOdb)>;
    fn git_odb_open(out: *mut *mut GitOdb, objects: *const c_char) -> c_int;
    fn git_odb_free(odb: *mut GitOdb);
    fn git_odb_read(out: *mut *mut GitObject, odb: *mut GitOdb, id: *const u64) -> c_int;
    fn git_odb_object_data(object: *mut GitObject) -> *const c_void;
    fn git_odb_object_size(object: *mut GitObject) -> usize;
    fn git_odb_object_free(object: *mut GitObject);
    fn git_odb_write(id: *mut u64, odb: *mut GitOdb, data: *const c_void, size: usize, kind: c_int) -> c_int;
    fn git_odb_backend_loose(out: *mut *mut GitBackend, objects: *const c_char, options: *mut c_void) -> c_int;
    fn git_odb_add_backend(odb: *mut GitOdb, backend: *mut GitBackend, priority: c_int) -> c_int;
    fn git_oid_from_string(out: *mut u64, text: *const c_char, kind: c_int) -> c_int;
}

/// A database of a folder with objects, which threads may share.
struct Database(*mut GitOdb);
// SAFETY: libgit2's database is made for several threads.
unsafe impl Sync for Database {}

impl Database {
    fn open(repository: &Path) -> Database {
        // (the first use of the crate starts libgit2)
        git2::Repository::open(repository).unwrap();
        let mut odb = std::ptr::null_mut();
        let objects = CString::new(repository.join(".git/objects").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { git_odb_open(&mut odb, objects.as_ptr()) }, 0);
        Database(odb)
    }

    /// The content, or what libgit2 answered.
    fn read(&self, id: Oid) -> Result<Vec<u8>, (c_int, String)> {
        // (longer than an id of either kind)
        let mut raw_id = [0_u64; 8];
        let text = CString::new(id.to_string()).unwrap();
        assert_eq!(unsafe { git_oid_from_string(raw_id.as_mut_ptr(), text.as_ptr(), SHA1) }, 0);
        let mut object = std::ptr::null_mut();
        let error = unsafe { git_odb_read(&mut object, self.0, raw_id.as_ptr()) };
        if error < 0 {
            return Err((error, git2::Error::last_error(error).message().to_string()));
        }
        unsafe {
            let (data, size) = (git_odb_object_data(object), git_odb_object_size(object));
            let content = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            git_odb_object_free(object);
            Ok(content)
        }
    }

    fn write(&self, content: &[u8]) -> c_int {
        let mut id = [0_u64; 8];
        unsafe { git_odb_write(id.as_mut_ptr(), self.0, content.as_ptr().cast(), content.len(), BLOB) }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        unsafe { git_odb_free(self.0) }
    }
}

fn repository(scratch: &Scratch, name: &str) -> std::path::PathBuf {
    let path = scratch.path(name);
    std::fs::create_dir_all(&path).unwrap();
    run_git(&path, &["init", "--quiet"]);
    path
}

fn store(repository: &Path, text: &str) -> Oid {
    let file = repository.join("content");
    std::fs::write(&file, text).unwrap();
    let id = run_git(repository, &["hash-object", "-w", "content"]);
    std::fs::remove_file(&file).unwrap();
    Oid::from_str(id.trim()).unwrap()
}

static OTHER: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());
static ADDED: AtomicUsize = AtomicUsize::new(0);

/// What another thread may do while an object is read without the lock: a place is added, and it comes first in the list.
extern "C" fn add_a_place(odb: *mut GitOdb) {
    let other = OTHER.swap(std::ptr::null_mut(), SeqCst);
    if other.is_null() {
        return;
    }
    let mut backend = std::ptr::null_mut();
    unsafe {
        assert_eq!(git_odb_backend_loose(&mut backend, other, std::ptr::null_mut()), 0);
        assert_eq!(git_odb_add_backend(odb, backend, 1000), 0);
        drop(CString::from_raw(other));
    }
    ADDED.fetch_add(1, SeqCst);
}

/// The object is only in the place that was added in front of those that were asked already. Going on after the place that was
/// asked last leaves it out, and "asked again after a refresh" doesn't find it either: loose files have no refresh.
#[test]
fn a_place_that_is_added_during_a_read_is_asked_too() {
    let _serial = serial();
    let scratch = Scratch::new("loose-place");
    let (here, there) = (repository(&scratch, "here"), repository(&scratch, "there"));
    let own = store(&here, "here\n");
    let id = store(&there, "there\n");
    let odb = Database::open(&here);
    assert_eq!(odb.read(own).unwrap(), b"here\n");
    assert_eq!(odb.read(id).unwrap_err().0, NOT_FOUND, "it is there before");
    let other = CString::new(there.join(".git/objects").to_str().unwrap()).unwrap();
    OTHER.store(other.into_raw(), SeqCst);
    unsafe { git_odb__on_read_without_lock = Some(add_a_place) };
    let found = odb.read(id);
    unsafe { git_odb__on_read_without_lock = None };
    assert_eq!(ADDED.load(SeqCst), 1, "nothing was read without the lock");
    assert_eq!(found.unwrap(), b"there\n");
    assert_eq!(odb.read(own).unwrap(), b"here\n");
}

/// Eight threads read 400 loose objects from one database while Git packs them and removes the files, and while another thread
/// replaces files by the same content, as a program does that writes an object which is there. The lock never kept other
/// programs away, so the answers are those of before: always the object. Windows may refuse to open a file that is just being
/// removed; there a refusal is counted, and only a wrong content fails.
#[test]
fn objects_are_found_while_another_program_packs_and_replaces_them() {
    let _serial = serial();
    let scratch = Scratch::new("loose-race");
    let (mut reads, mut refused, mut replaced) = (0, Vec::new(), 0);
    for round in 0..5 {
        let work = repository(&scratch, &format!("work-{round}"));
        for file in 0..400 {
            let lines: String = (0..file % 50 + 1).map(|line| format!("{round} {file} {line}\n")).collect();
            std::fs::write(work.join(format!("{file}.txt")), lines).unwrap();
        }
        run_git(&work, &["add", "--all"]);
        run_git(&work, &["commit", "--quiet", "-m", "files"]);
        let list = run_git(&work, &["ls-tree", "-r", "HEAD"]);
        let files: Vec<(Oid, Vec<u8>)> = (list.lines())
            .map(|line| {
                let (head, name) = line.split_once('\t').unwrap();
                (Oid::from_str(head.split(' ').nth(2).unwrap()).unwrap(), std::fs::read(work.join(name)).unwrap())
            })
            .collect();
        assert_eq!(files.len(), 400);
        let odb = Database::open(&work);
        let is_over = AtomicBool::new(false);
        let (count, moved) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let failures = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let (odb, files, is_over, count, failures) = (&odb, &files, &is_over, &count, &failures);
                scope.spawn(move || {
                    let mut last = false;
                    while !last {
                        // (once more when all is packed)
                        last = is_over.load(SeqCst);
                        for at in 0..files.len() {
                            let (id, content) = &files[(at + thread / 2 * 100) % files.len()];
                            match odb.read(*id) {
                                Ok(read) => assert!(read == *content, "{id} has another content"),
                                Err(error) if last || !cfg!(windows) => panic!("{id}: {error:?}"),
                                Err(error) => failures.lock().unwrap().push(error),
                            }
                            count.fetch_add(1, SeqCst);
                        }
                    }
                });
            }
            scope.spawn(|| {
                for (id, _) in files.iter().cycle().take(4000) {
                    if is_over.load(SeqCst) {
                        break;
                    }
                    let id = id.to_string();
                    let folder = work.join(".git/objects").join(&id[..2]);
                    let (file, new) = (folder.join(&id[2..]), folder.join("tmp_obj_test"));
                    // (either fails when the file is gone or, on Windows, is being read)
                    if std::fs::copy(&file, &new).is_ok() && std::fs::rename(&new, &file).is_ok() {
                        moved.fetch_add(1, SeqCst);
                    }
                    let _ = std::fs::remove_file(&new);
                }
            });
            // the application itself writes objects that are there
            scope.spawn(|| {
                for (id, content) in &files {
                    assert_eq!(odb.write(content), 0, "{id}: {}", git2::Error::last_error(-1).message());
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(30));
            let packed = oracle_command(&work).args(["repack", "-a", "-d", "-q"]).status().unwrap();
            is_over.store(true, SeqCst);
            assert!(packed.success());
        });
        reads += count.into_inner();
        replaced += moved.into_inner();
        refused.extend(failures.into_inner().unwrap());
    }
    println!("EVIDENCE: {reads} reads, {replaced} files replaced, {} refused {:?}", refused.len(), refused.first());
    assert!(reads >= 5 * 8 * 400 && replaced > 0);
}
