//! `core.sharedRepository`: who else may read and write what is made in the repository's folder. A file gets its mode on the
//! open handle before anything is written to it, so that one that is not for others is never readable for them, and one that
//! is left by a killed write has the mode too. What Git does, from runs: artifacts/nogit/design/shared-repository.md and
//! tests/native_shared_repository.rs. libgit2 asks here for each file and folder that it makes (third_party/libgit2-sys/
//! README.md, patch 41).
//!
//! A write takes the rule with the repository's settings ([`read`]), for this thread and for the repository's folders. What is
//! made outside of them (working files, the person's own settings) keeps the mode of the umask. Without the
//! setting nothing is asked of the system. On Windows there is no rule: the folder's access list counts, for Git too.

use crate::config_value;
use anyhow::Result;
use git2::{Config, Repository};
use std::cell::{Cell, RefCell};
#[cfg(unix)]
use std::ffi::{c_char, c_int};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// The rights that the setting gives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Rule {
    /// These besides what the umask leaves.
    Add(u32),
    /// These and no others.
    Exactly(u32),
}

const GROUP: Rule = Rule::Add(0o660);
const EVERYBODY: Rule = Rule::Add(0o664);
const OWNER: u32 = 0o600;

/// The rule of a value; the error is Git's.
fn rule_of(value: Option<&str>) -> Result<Option<Rule>, String> {
    let Some(value) = value else { return Ok(Some(GROUP)) };
    match value {
        "" | "umask" => return Ok(None),
        "group" => return Ok(Some(GROUP)),
        "all" | "world" | "everybody" => return Ok(Some(EVERYBODY)),
        _ => {}
    }
    if let Some(number) = octal(value) {
        return match number {
            0 => Ok(None),
            1 => Ok(Some(GROUP)),
            2 => Ok(Some(EVERYBODY)),
            _ if number & OWNER != OWNER => Err(format!(
                "problem with core.sharedRepository filemode value (0{number:03o}).\nThe owner of files must always have read \
                 and write permissions."
            )),
            _ => Ok(Some(Rule::Exactly(number & 0o666))),
        };
    }
    match config_value::boolean(value) {
        Some(true) => Ok(Some(GROUP)),
        Some(false) => Ok(None),
        None => Err(format!("bad boolean config value '{value}' for 'core.sharedrepository'")),
    }
}

/// A whole number in base eight, with a sign perhaps (`-1` has every bit).
fn octal(value: &str) -> Option<u32> {
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let number = i64::from_str_radix(digits, 8).ok().filter(|_| digits.starts_with(|c: char| c.is_ascii_digit()))?;
    let number = i32::try_from(if negative { -number } else { number }).ok()?;
    Some(number as u32)
}

#[cfg(unix)]
impl Rule {
    /// What `mode` (its rights, without the kind) becomes.
    fn mode(self, mode: u32, folder: bool) -> u32 {
        let (mut given, keep) = match self {
            Rule::Add(bits) => (bits, mode),
            Rule::Exactly(bits) => (bits, mode & !0o777),
        };
        // (an object: nobody writes to it)
        if mode & 0o200 == 0 {
            given &= !0o222;
        }
        if folder || mode & 0o100 != 0 {
            given |= (given & 0o444) >> 2;
        }
        let mode = keep | given;
        if folder && mode & 0o077 != 0 { mode | 0o2000 } else { mode }
    }
}

/// The Git folders that this thread writes to, each with its rule. One can be in another (a submodule's in that of the
/// project around it, which has settings of its own): the innermost counts.
type Folders = Vec<(PathBuf, Option<Rule>)>;

thread_local! {
    static FOLDERS: RefCell<Folders> = const { RefCell::new(Vec::new()) };
    /// Whether a write runs on this thread: outside of one, what is known may be of an earlier time.
    static IN_WRITE: Cell<bool> = const { Cell::new(false) };
}

/// From here on the setting of `repo` counts for what this thread makes in its folders, until the write ends ([`enter`]).
pub(crate) fn read(repo: &Repository, config: &Config, operation: &str) -> Result<()> {
    take(config, operation, &[repo.path(), repo.commondir()])
}

/// Whether this write has asked for the setting of `repo`.
pub(crate) fn knows(repo: &Repository) -> bool {
    IN_WRITE.get() && FOLDERS.with_borrow(|known| known.iter().any(|(path, _)| path == repo.path()))
}

/// The same as [`read`] for a repository that is made in `folders`.
pub(crate) fn take(config: &Config, operation: &str, folders: &[&Path]) -> Result<()> {
    let setting = config_value::setting(config, "core.sharedrepository").map_err(|e| e.unsupported(operation))?;
    let rule = match setting.filter(|_| cfg!(unix)) {
        None => None,
        Some(setting) => {
            let text = match &setting.value {
                None => None,
                Some(_) => Some(setting.text().map_err(|e| e.unsupported(operation))?),
            };
            rule_of(text).map_err(|why| crate::process::git_error(format!("fatal: {why}"), 128))?
        }
    };
    FOLDERS.with_borrow_mut(|known| {
        for folder in folders {
            known.retain(|(path, _)| path != folder);
            known.push((folder.to_path_buf(), rule));
        }
    });
    Ok(())
}

/// No folder is known for the time of one write; what was there before comes back with the drop.
pub(crate) struct Scope(Folders, bool);

pub(crate) fn enter() -> Scope {
    Scope(FOLDERS.take(), IN_WRITE.replace(true))
}

/// What `work` makes keeps the mode of the umask: the state files that Git does not share.
pub(crate) fn as_umask<T>(work: impl FnOnce() -> T) -> T {
    let _none = enter();
    work()
}

impl Drop for Scope {
    fn drop(&mut self) {
        FOLDERS.set(std::mem::take(&mut self.0));
        IN_WRITE.set(self.1);
    }
}

/// What this thread knows, for the threads that work for it.
pub(crate) struct Here(Folders);

pub(crate) fn here() -> Here {
    Here(FOLDERS.with_borrow(Clone::clone))
}

impl Here {
    pub(crate) fn follow(&self) {
        FOLDERS.set(self.0.clone());
    }
}

/// The rule for something at `path`.
fn rule_at(path: &Path) -> Option<Rule> {
    // (a thread that is ending has none)
    let found = FOLDERS.try_with(|known| {
        let known = known.borrow();
        if known.iter().all(|(_, rule)| rule.is_none()) {
            return None;
        }
        let inside = known.iter().filter(|(folder, _)| path.starts_with(folder));
        inside.max_by_key(|(folder, _)| folder.components().count()).and_then(|(_, rule)| *rule)
    });
    found.ok().flatten()
}

/// Gives the new file at `path`, that nothing was written to yet, its mode. A mode that is right is not set again.
#[cfg(unix)]
pub(crate) fn file(file: &File, path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(rule) = rule_at(path) else { return Ok(()) };
    let mode = file.metadata()?.permissions().mode() & 0o7777;
    let wanted = rule.mode(mode, false);
    if wanted == mode { Ok(()) } else { file.set_permissions(std::fs::Permissions::from_mode(wanted)) }
}

/// Gives the new folder `path` its mode.
#[cfg(unix)]
pub(crate) fn folder(path: &Path) -> io::Result<()> {
    rule_at(path).map_or(Ok(()), |rule| set_folder(path, rule))
}

#[cfg(unix)]
fn set_folder(path: &Path, rule: Rule) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::symlink_metadata(path)?.permissions().mode() & 0o7777;
    let wanted = rule.mode(mode, true);
    if wanted == mode { Ok(()) } else { std::fs::set_permissions(path, std::fs::Permissions::from_mode(wanted)) }
}

#[cfg(not(unix))]
pub(crate) fn file(_: &File, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn folder(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Gives `path`, a folder that is made outside of the repository's folder `like`, the mode it would have there: the working
/// folder of an added worktree.
#[cfg(unix)]
pub(crate) fn folder_as_in(path: &Path, like: &Path) -> io::Result<()> {
    rule_at(like).map_or(Ok(()), |rule| set_folder(path, rule))
}

#[cfg(not(unix))]
pub(crate) fn folder_as_in(_: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

/// `create_dir_all`, where each folder that is made gets its mode.
pub(crate) fn create_folders(path: &Path) -> io::Result<()> {
    create_folders_as(path, folder)
}

/// [`create_folders`] for the folder of Git LFS, where git-lfs gives the rights of the setting and none of the umask's (770
/// and 660 for `group`: `native_shared_repository`, `the_objects_of_git_lfs_have_its_modes`).
pub(crate) fn create_lfs_folders(path: &Path) -> io::Result<()> {
    create_folders_as(path, |new| lfs_mode(new, new, true))
}

/// The same for a new file there.
pub(crate) fn lfs_file(file: &File, path: &Path) -> io::Result<()> {
    lfs_mode(file, path, false)
}

#[cfg(unix)]
fn lfs_mode(new: impl Settable, path: &Path, is_folder: bool) -> io::Result<()> {
    let Some(Rule::Add(bits) | Rule::Exactly(bits)) = rule_at(path) else { return Ok(()) };
    // (the group's bit of the folder around it is passed on by the system, and stays)
    let rule = Rule::Exactly(bits);
    let mode = new.mode()?;
    let wanted = if is_folder { mode & 0o7000 | (rule.mode(0o700, true) & 0o777) } else { rule.mode(mode, false) };
    if wanted == mode { Ok(()) } else { new.set_mode(wanted) }
}

#[cfg(not(unix))]
fn lfs_mode<T>(_: T, _: &Path, _: bool) -> io::Result<()> {
    Ok(())
}

/// An open file, or a folder by its path.
#[cfg(unix)]
trait Settable {
    fn mode(&self) -> io::Result<u32>;
    fn set_mode(&self, mode: u32) -> io::Result<()>;
}

#[cfg(unix)]
impl Settable for &File {
    fn mode(&self) -> io::Result<u32> {
        use std::os::unix::fs::PermissionsExt;
        Ok(self.metadata()?.permissions().mode() & 0o7777)
    }

    fn set_mode(&self, mode: u32) -> io::Result<()> {
        self.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))
    }
}

#[cfg(unix)]
impl Settable for &Path {
    fn mode(&self) -> io::Result<u32> {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::symlink_metadata(self)?.permissions().mode() & 0o7777)
    }

    fn set_mode(&self, mode: u32) -> io::Result<()> {
        std::fs::set_permissions(self, std::os::unix::fs::PermissionsExt::from_mode(mode))
    }
}

fn create_folders_as(path: &Path, share: impl Fn(&Path) -> io::Result<()>) -> io::Result<()> {
    if rule_at(path).is_none() {
        return std::fs::create_dir_all(path);
    }
    let mut missing = Vec::new();
    let mut at = Some(path);
    while let Some(folder) = at.filter(|folder| !folder.as_os_str().is_empty() && !folder.is_dir()) {
        missing.push(folder);
        at = folder.parent();
    }
    for new in missing.into_iter().rev() {
        match std::fs::create_dir(new) {
            Ok(()) => share(new)?,
            // (another program was faster)
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && new.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Opens the log at `path` to add a line; it is made, with its folders, when it is not there. A log that is there already
/// gets the mode too, and one whose mode the system does not let us set is written all the same, as with Git.
pub(crate) fn open_log(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        create_folders(parent)?;
    }
    let log = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
    let _ = file(&log, path);
    Ok(log)
}

/// `written::write` for a file that is made in the repository's folder.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)?;
    file(&new, path)?;
    crate::written::finish(new, bytes, path)
}

/// `git_dir` was just made, by this write and for nobody yet. When the person's settings share new repositories, everything
/// in it gets its mode, and the repository says so itself, as after `git init`.
pub(crate) fn new_repository(git_dir: &Path, operation: &str) -> Result<()> {
    let failed = |error: git2::Error| crate::process::git_error(format!("fatal: {}", error.message()), 128);
    let config = Repository::open(git_dir).and_then(|repo| repo.config()).map_err(failed)?;
    take(&config, operation, &[git_dir])?;
    let Some(rule) = rule_at(git_dir) else { return Ok(()) };
    everything(git_dir)
        .map_err(|error| crate::process::git_error(format!("fatal: cannot share the repository: {error}"), 128))?;
    let value = match rule {
        GROUP => "1".to_string(),
        EVERYBODY => "2".to_string(),
        Rule::Add(bits) | Rule::Exactly(bits) => format!("0{bits:o}"),
    };
    super::config_text::Written::write(&git_dir.join("config"), operation, |_| {
        Ok(vec![("core.sharedrepository", value.as_str()), ("receive.denyNonFastforwards", "true")])
    })
    .map(drop)
}

fn everything(folder_at: &Path) -> io::Result<()> {
    let mut left = vec![folder_at.to_path_buf()];
    while let Some(folder_at) = left.pop() {
        folder(&folder_at)?;
        for entry in std::fs::read_dir(folder_at)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                left.push(entry.path());
            } else if kind.is_file() {
                file(&File::open(entry.path())?, &entry.path())?;
            }
        }
    }
    Ok(())
}

/// [`write`], where the new file takes the place of `old` and begins with its mode.
pub(crate) fn write_like(path: &Path, bytes: &[u8], old: &Path) -> io::Result<()> {
    let new = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)?;
    #[cfg(unix)]
    if let Ok(old) = std::fs::metadata(old) {
        new.set_permissions(old.permissions())?;
    }
    #[cfg(not(unix))]
    let _ = old;
    file(&new, path)?;
    crate::written::finish(new, bytes, path)
}

/// (Called by libgit2 on any thread for each file, open as `fd`, and each folder, `fd` -1, that it made: 0, or the number of
/// the system's error.)
#[cfg(unix)]
extern "C" fn made(fd: c_int, path: *const c_char) -> c_int {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: libgit2 gives a text that ends with a zero and lives for the call.
    let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(path) }.to_bytes()));
    if rule_at(path).is_none() {
        return 0;
    }
    let done = if fd < 0 {
        folder(path)
    } else {
        // SAFETY: libgit2 holds the file open for the call, and this value is never dropped, which would close it.
        let open = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
        file(&open, path)
    };
    // (5: EIO)
    done.map_or_else(|error| error.raw_os_error().unwrap_or(5), |()| 0)
}

/// Called where the engine starts.
pub(crate) fn start() {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn p_made_set(made: extern "C" fn(c_int, *const c_char) -> c_int);
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: a plain C function that keeps a function which lives as long as the process.
        ONCE.call_once(|| unsafe { p_made_set(made) });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// libgit2 writes the tables of a reftable, and their list, in a way of its own. With Git 2.56.1 they have the modes of
    /// other files: 660, 664 and 600 for these values. (In a process of its own, because the umask belongs to the whole process.)
    #[test]
    fn the_tables_of_a_reftable_are_shared() {
        use std::os::unix::process::CommandExt;
        const CHILD: &str = "SGD_SHARED_TABLES_CHILD";
        if std::env::var_os(CHILD).is_none() {
            unsafe extern "C" {
                fn umask(mask: u32) -> u32;
            }
            let name = "native_write::sharing::tests::the_tables_of_a_reftable_are_shared";
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", name, "--nocapture"]).env(CHILD, "1");
            // SAFETY: between fork and exec the child calls one function, which only sets a number of the process.
            unsafe {
                child.pre_exec(|| {
                    umask(0o022);
                    Ok(())
                })
            };
            let output = child.output().unwrap();
            let [said, wrong] = [output.stdout, output.stderr].map(|text| String::from_utf8(text).unwrap());
            assert!(output.status.success() && said.contains("1 passed"), "{said}{wrong}");
            return;
        }
        start();
        for (value, mode) in [("0660", 0o660), ("group", 0o664), ("0600", 0o600)] {
            let folder = std::env::temp_dir().join(format!("sgd-shared-tables-{}-{value}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let mut options = git2::RepositoryInitOptions::new();
            let made = Repository::init_opts(&folder, options.external_template(false)).unwrap();
            drop(made);
            let git_dir = folder.join(".git");
            std::fs::create_dir_all(git_dir.join("reftable")).unwrap();
            std::fs::write(git_dir.join("reftable").join("tables.list"), "").unwrap();
            let text = "[core]\n\trepositoryformatversion = 1\n[extensions]\n\trefstorage = reftable\n[core]\n\tlogAllRefUpdates = false\n";
            std::fs::write(git_dir.join("config"), format!("{text}[core]\n\tsharedRepository = {value}\n")).unwrap();

            let _scope = enter();
            let repo = Repository::open(&folder).unwrap();
            read(&repo, &repo.config().unwrap(), "test").unwrap();
            let who = git2::Signature::new("a", "a@example.invalid", &git2::Time::new(1_700_000_000, 0)).unwrap();
            repo.reference_symbolic("HEAD", "refs/heads/main", true, "").unwrap();
            let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
            let id = repo.commit(None, &who, &who, "a", &tree, &[]).unwrap();
            repo.reference("refs/heads/new", id, false, "new").unwrap();

            let tables = git_dir.join("reftable");
            let files: Vec<_> = std::fs::read_dir(&tables).unwrap().map(|entry| entry.unwrap().path()).collect();
            assert!(files.len() > 1, "{files:?}");
            for file in files {
                let found = file.metadata().unwrap().permissions().mode() & 0o7777;
                assert_eq!(format!("{found:o}"), format!("{mode:o}"), "{value}: {file:?}");
            }
            std::fs::remove_dir_all(&folder).unwrap();
        }
    }
}
