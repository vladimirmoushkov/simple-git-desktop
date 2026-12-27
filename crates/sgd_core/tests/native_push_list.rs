//! What the list of a folder's references says after a push into it: what is there when somebody asks, whatever became of
//! each branch. The push itself does not list them a second time.
//!
//! git2 closes the connection with each push, so libgit2 is called directly where it has to stay open.

mod common;

use common::{Sandbox, run};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};

#[repr(C)]
struct Strings {
    strings: *const *const c_char,
    count: usize,
}

unsafe extern "C" {
    fn git_repository_open(out: *mut *mut c_void, path: *const c_char) -> c_int;
    fn git_repository_free(repo: *mut c_void);
    fn git_remote_lookup(out: *mut *mut c_void, repo: *mut c_void, name: *const c_char) -> c_int;
    fn git_remote_free(remote: *mut c_void);
    fn git_remote_connect(
        remote: *mut c_void,
        direction: c_int,
        callbacks: *const c_void,
        proxy: *const c_void,
        headers: *const c_void,
    ) -> c_int;
    fn git_remote_connected(remote: *const c_void) -> c_int;
    fn git_remote_disconnect(remote: *mut c_void) -> c_int;
    fn git_remote_upload(remote: *mut c_void, refspecs: *const Strings, options: *const c_void) -> c_int;
    fn git_remote_download(remote: *mut c_void, refspecs: *const Strings, options: *const c_void) -> c_int;
}

/// The remote `origin` of a repository, as libgit2 has it.
struct Raw {
    repo: *mut c_void,
    remote: *mut c_void,
}

impl Raw {
    fn new(work: &Path) -> Raw {
        // (starts libgit2)
        git2::Repository::open(work).unwrap();
        let mut raw = Raw { repo: std::ptr::null_mut(), remote: std::ptr::null_mut() };
        let path = CString::new(work.to_str().unwrap()).unwrap();
        // SAFETY: the texts live for the calls, and both handles are freed once, when `raw` is dropped
        unsafe {
            assert_eq!(git_repository_open(&mut raw.repo, path.as_ptr()), 0);
            assert_eq!(git_remote_lookup(&mut raw.remote, raw.repo, c"origin".as_ptr()), 0);
        }
        raw
    }

    fn connect(&self, direction: git2::Direction) {
        let (direction, none) = (c_int::from(direction == git2::Direction::Push), std::ptr::null());
        // SAFETY: a living handle; no options are given
        assert_eq!(unsafe { git_remote_connect(self.remote, direction, none, none, none) }, 0);
    }

    fn is_connected(&self) -> bool {
        // SAFETY: a living handle
        unsafe { git_remote_connected(self.remote) != 0 }
    }

    fn close(&self) {
        // SAFETY: a living handle
        assert_eq!(unsafe { git_remote_disconnect(self.remote) }, 0);
    }

    fn with(refspecs: &[&str], call: impl FnOnce(*const Strings) -> c_int) -> c_int {
        let texts: Vec<CString> = refspecs.iter().map(|text| CString::new(*text).unwrap()).collect();
        let pointers: Vec<*const c_char> = texts.iter().map(|text| text.as_ptr()).collect();
        call(&Strings { strings: pointers.as_ptr(), count: pointers.len() })
    }

    /// A push that leaves the connection open.
    fn push(&self, refspecs: &[&str]) {
        // SAFETY: a living handle, and texts that live for the call
        assert_eq!(Raw::with(refspecs, |all| unsafe { git_remote_upload(self.remote, all, std::ptr::null()) }), 0);
    }

    fn fetch(&self, refspecs: &[&str]) -> c_int {
        // SAFETY: as for a push
        Raw::with(refspecs, |all| unsafe { git_remote_download(self.remote, all, std::ptr::null()) })
    }

    /// Each name with its value, in the order of the list. The error is libgit2's.
    fn list(&self) -> Result<Vec<String>, String> {
        list(self.remote)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: made in `new`, and not used after this
        unsafe {
            git_remote_free(self.remote);
            git_repository_free(self.repo);
        }
    }
}

fn list(remote: *mut c_void) -> Result<Vec<String>, String> {
    #[repr(C)]
    struct Head {
        local: c_int,
        // (the size of an id with SHA-256: its bytes, and the kind before them)
        ids: [[u8; ID]; 2],
        name: *const c_char,
        symref_target: *const c_char,
    }
    const ID: usize = 33;
    unsafe extern "C" {
        fn git_remote_ls(out: *mut *const *const Head, size: *mut usize, remote: *mut c_void) -> c_int;
        fn git_oid_tostr_s(id: *const u8) -> *const c_char;
    }
    let (mut heads, mut count) = (std::ptr::null(), 0);
    // SAFETY: a living handle; the list is read before anything else is asked of it
    unsafe {
        if git_remote_ls(&mut heads, &mut count, remote) != 0 {
            return Err(git2::Error::last_error(-1).message().to_string());
        }
        let text = |text: *const c_char| std::ffi::CStr::from_ptr(text).to_str().unwrap().to_string();
        Ok((0..count)
            .map(|at| &**heads.add(at))
            .map(|head| format!("{} {}", text(head.name), text(git_oid_tostr_s(head.ids[0].as_ptr()))))
            .collect())
    }
}

/// The references as Git has them in the folder.
fn there(folder: &Path) -> Vec<String> {
    let text = run(folder, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    text.lines().map(str::to_string).collect()
}

/// A repository with three commits, and the folder that it pushes into.
fn world(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let (work, folder) = (sandbox.init("work"), sandbox.path(&["to.git"]));
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", folder.to_str().unwrap()]);
    for name in ["one", "two", "three"] {
        run(&work, &["commit", "--quiet", "--allow-empty", "-m", name]);
        run(&work, &["tag", name]);
    }
    run(&work, &["remote", "add", "origin", folder.to_str().unwrap()]);
    run(&work, &["push", "--quiet", "origin", "one:refs/heads/main", "one:refs/heads/gone", "one:refs/heads/a"]);
    run(&work, &["push", "--quiet", "origin", "one:refs/heads/kept", "one:refs/hidden/x"]);
    run(&folder, &["config", "transfer.hideRefs", "refs/hidden"]);
    run(&folder, &["symbolic-ref", "refs/heads/alias", "refs/heads/later"]);
    (work, folder)
}

/// One push moves a branch, makes one, deletes one, and can't make another; a symbolic branch leads somewhere from then on.
/// The list is the folder's own then, on the open connection and after it.
#[test]
fn after_a_push_the_list_is_what_the_folder_has() {
    let sandbox = Sandbox::new("push_list");
    let (work, folder) = world(&sandbox);
    let raw = Raw::new(&work);
    raw.connect(git2::Direction::Push);
    let before = raw.list().unwrap();
    assert_eq!(before, there(&folder));
    // (a branch below `a`, which is a branch, can't be made)
    raw.push(&[
        "refs/tags/two:refs/heads/main",
        "refs/tags/two:refs/heads/a/b",
        "refs/tags/two:refs/heads/later",
        ":refs/heads/gone",
    ]);
    let after = there(&folder);
    let names =
        |list: &[String]| list.iter().map(|line| line.split(' ').next().unwrap().to_string()).collect::<Vec<_>>();
    let expected = ["a", "alias", "kept", "later", "main"].map(|name| format!("refs/heads/{name}"));
    assert_eq!(names(&after)[..5], expected, "fixture");
    assert!(raw.is_connected());
    assert_eq!(raw.list().unwrap(), after);
    // the same list, until there is another push
    assert_eq!(raw.list().unwrap(), after);
    raw.push(&["refs/tags/three:refs/heads/main"]);
    raw.close();
    assert_ne!(there(&folder), after, "fixture");
    assert_eq!(raw.list().unwrap(), there(&folder), "after the connection too");
    // a new connection lists for itself: HEAD belongs to it when it is for a fetch
    raw.connect(git2::Direction::Fetch);
    let fetched = raw.list().unwrap();
    assert!(fetched[0].starts_with("HEAD ") && fetched[1..] == there(&folder)[..], "{fetched:?}");
}

/// A fetch on the connection of a push takes what is there by then, also what somebody else made after the push.
#[test]
fn a_fetch_after_a_push_on_one_connection_finds_what_came_since() {
    let sandbox = Sandbox::new("push_then_fetch");
    let (work, folder) = world(&sandbox);
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", folder.to_str().unwrap(), other.to_str().unwrap()]);
    let raw = Raw::new(&work);
    raw.connect(git2::Direction::Push);
    raw.push(&["refs/tags/two:refs/heads/main"]);
    run(&other, &["commit", "--quiet", "--allow-empty", "-m", "theirs"]);
    run(&other, &["push", "--quiet", "origin", "HEAD:refs/heads/theirs"]);
    let theirs = run(&other, &["rev-parse", "HEAD"]);
    assert_eq!(raw.fetch(&["refs/heads/theirs:refs/remotes/origin/theirs"]), 0);
    assert_eq!(run(&work, &["cat-file", "-t", theirs.trim()]).trim(), "commit");
}

/// While the folder can't be listed again, whoever asks is told so, and is not given the list from before the push.
#[test]
fn a_list_that_cannot_be_read_again_is_an_error_until_it_can() {
    let sandbox = Sandbox::new("push_list_gone");
    let (work, folder) = world(&sandbox);
    let away = sandbox.path(&["away.git"]);
    for closed in [false, true] {
        let raw = Raw::new(&work);
        raw.connect(git2::Direction::Push);
        raw.push(&[if closed { "refs/tags/three:refs/heads/main" } else { "refs/tags/two:refs/heads/main" }]);
        if closed {
            raw.close();
        }
        std::fs::rename(&folder, &away).unwrap();
        for _ in 0..2 {
            assert!(raw.list().is_err(), "closed {closed}");
        }
        std::fs::rename(&away, &folder).unwrap();
        assert_eq!(raw.list().unwrap(), there(&folder), "closed {closed}");
    }
}
