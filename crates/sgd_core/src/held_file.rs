//! Windows: another program (a virus scanner, an editor, a backup) can hold a file so that nobody else can open it, mostly for some
//! milliseconds after it was written. What is read of the Git folder waits for that, as the writes do: references, `HEAD`, the
//! configuration and the index. One that stays held is the system's error after a second, and the operation that failed by it says which
//! file it was ([`told`]). Elsewhere these are plain reads.

use crate::errors::{GitError, Unsupported, busy_error, git_error, unsupported_error};
use crate::model::RepositoryLocation;
use std::io::Result;
use std::path::Path;

/// `std::fs::read`.
pub(crate) fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    patiently(|| std::fs::read(path.as_ref()))
}

/// `std::fs::read_to_string`.
pub(crate) fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    patiently(|| std::fs::read_to_string(path.as_ref()))
}

/// `File::open`.
pub(crate) fn open(path: impl AsRef<Path>) -> Result<std::fs::File> {
    patiently(|| std::fs::File::open(path.as_ref()))
}

/// `read`, again after a growing pause while another program holds the file (one second in all).
pub(crate) fn patiently<T>(read: impl Fn() -> Result<T>) -> Result<T> {
    for pause in crate::native_patch::BUSY_PAUSES_MS {
        match read() {
            Err(error) if crate::native_patch::held_by_another(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
            other => return other,
        }
    }
    read()
}

/// `name` is held for good: what a fetch, a pull, a push, a write and a read say, each in place of what followed from it.
pub(crate) fn sentence(name: &str, also: &str) -> String {
    format!(
        "cannot read {name}: another program holds its file in the repository's folder open.{also} Try again in a moment"
    )
}

/// The error of an operation that has failed, with the reason a person can do something about: while another program holds `HEAD`,
/// its branch, `packed-refs`, the configuration or the index, libgit2 and the readers here call them missing, unborn or not
/// supported. The files are looked at only now. An error that did not follow from the held file (a branch that exists already, a
/// write that ended half-way) keeps its words and says the other thing after them.
pub(crate) fn told(location: &RepositoryLocation, error: anyhow::Error) -> anyhow::Error {
    let unsupported = error.downcast_ref::<Unsupported>().map(|error| error.operation.clone());
    let code = error.downcast_ref::<GitError>().map(|error| error.exit_code);
    // (a cancellation, a question to the person and the like are no failures)
    if unsupported.is_none() && code.is_none() && !error.is::<git2::Error>() && !error.is::<std::io::Error>() {
        return error;
    }
    let said = format!("{error:#}");
    if said.contains("another program") {
        return error;
    }
    let Some(name) = held_now(location) else { return error };
    if let Some(operation) = unsupported {
        return unsupported_error(operation, sentence(&name, ""));
    }
    let code = code.unwrap_or(128);
    match follows(&said, &name) {
        true => git_error(format!("fatal: {}.", sentence(&name, "")), code),
        false => git_error(format!("{}\nAlso {}.", said.trim_end(), sentence(&name, "")), code),
    }
}

/// [`told`] for a status: `Busy`, so that whoever shows one keeps the last good one and reads again.
pub(crate) fn told_status(location: &RepositoryLocation, error: anyhow::Error) -> anyhow::Error {
    if !error.is::<Unsupported>() && !error.is::<crate::errors::Busy>() {
        return error;
    }
    match held_now(location) {
        Some(name) => busy_error("status", format!("{IT_HOLDS}{name} in the repository's folder open")),
        None => error,
    }
}

/// (it: the other program, which the words of `Busy` begin with)
const IT_HOLDS: &str = "it holds ";

/// A file without which the branch can still be told.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    Index,
    PackedRefs,
}

/// The held file that ended a status with `error`, when only the index or packed-refs was it and none that tells the branch is held
/// now.
pub(crate) fn leaves_the_branch(location: &RepositoryLocation, error: &anyhow::Error) -> Option<Held> {
    let reason = crate::errors::busy(error)?.reason.strip_prefix(IT_HOLDS)?;
    let (held, _) = [(Held::Index, "index "), (Held::PackedRefs, "packed-refs ")]
        .into_iter()
        .find(|(_, name)| reason.starts_with(name))?;
    held_now(location).is_none_or(|name| ["index", "packed-refs"].contains(&name.as_str())).then_some(held)
}

/// Whether what was said is only that the file `name` could not be read. (The system's own words are in the person's language.)
fn follows(said: &str, name: &str) -> bool {
    let system = [32, 33].map(|code| std::io::Error::from_raw_os_error(code).to_string());
    let Some(said) = said.trim_end().strip_prefix("fatal: ") else { return false };
    let own = system.iter().fold(said.to_string(), |said, words| said.replace(words.as_str(), ""));
    own.is_empty() || own.contains(name) && !own.contains('\n') && !own.contains(". ")
}

/// The first file of the Git folder that another program holds at this moment, by the name Git has for it.
fn held_now(location: &RepositoryLocation) -> Option<String> {
    if !cfg!(any(windows, test)) {
        return None;
    }
    let (own, common) = (&location.git_directory, &location.common_directory);
    let mut files = vec![(own.join("HEAD"), "HEAD".to_string())];
    let head = std::fs::read(own.join("HEAD")).unwrap_or_default();
    if let Some(branch) = std::str::from_utf8(&head).ok().and_then(|head| head.strip_prefix("ref:"))
        && git2::Reference::is_valid_name(branch.trim())
    {
        files.push((common.join(branch.trim()), branch.trim().to_string()));
    }
    files.extend(["packed-refs", "config"].map(|name| (common.join(name), name.to_string())));
    files.extend(["config.worktree", "index"].map(|name| (own.join(name), name.to_string())));
    files.into_iter().find(|(file, _)| is_held(file)).map(|(_, name)| name)
}

fn is_held(file: &Path) -> bool {
    #[cfg(test)]
    if HELD.with_borrow(|held| held.as_deref() == Some(file)) {
        return true;
    }
    std::fs::File::open(file).is_err_and(|error| crate::native_patch::held_by_another(&error))
}

#[cfg(test)]
thread_local! {
    /// A file that counts as held (only Windows can hold one).
    static HELD: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_file_that_is_held_is_asked_for_again_and_any_other_answer_counts_at_once() {
        for (refusals, held, asked, works) in
            [(0, true, 1, true), (2, true, 3, true), (99, true, 6, false), (1, false, 1, false)]
        {
            let count = AtomicUsize::new(0);
            let kind = if held { ErrorKind::ResourceBusy } else { ErrorKind::NotFound };
            let answer = patiently(|| match count.fetch_add(1, Ordering::Relaxed) {
                at if at < refusals => Err(kind.into()),
                at => Ok(at),
            });
            assert_eq!((count.into_inner(), answer.is_ok()), (asked, works), "{refusals} {kind:?}");
            assert_eq!(answer.err().map(|error| error.kind()), (!works).then_some(kind));
        }
    }

    /// The readers of these files: a plain read there fails for a file that is held for a moment.
    #[test]
    fn references_head_configuration_and_index_are_read_patiently() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let readers = "cache_tree.rs index.rs layout.rs network_current.rs network_packed.rs object_id.rs ref_store.rs \
                       ref_store/files.rs ref_store/listing.rs ref_store/packed_order.rs ref_store/refs.rs ref_store/replaced.rs \
                       ref_store/stash_log.rs stash.rs submodule_details.rs";
        for file in readers.split_whitespace() {
            let text = std::fs::read_to_string(source.join(file)).unwrap().replace("\r\n", "\n");
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (number, line) in code.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
                let plain = ["fs::read(", "fs::read_to_string(", "File::open("].iter().any(|read| line.contains(read));
                assert!(!plain, "{file}, line {}: {line}", number + 1);
            }
        }
    }

    /// A checkout with one commit; `HELD` names a file of its Git folder.
    fn checkout(name: &str) -> (crate::Git, RepositoryLocation) {
        let folder = std::env::temp_dir().join(format!("sgd-held-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut options = git2::RepositoryInitOptions::new();
        let _ = options.initial_head("main");
        let repo = git2::Repository::init_opts(&folder, &options).unwrap();
        let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1, 0)).unwrap();
        let tree = repo.find_tree(repo.index().unwrap().write_tree().unwrap()).unwrap();
        repo.commit(Some("HEAD"), &who, &who, "one", &tree, &[]).unwrap();
        repo.index().unwrap().write().unwrap();
        // (by hand: `Git::open` sets libgit2 up for one configuration in the whole process)
        let location = RepositoryLocation {
            common_directory: repo.path().to_path_buf(),
            git_directory: repo.path().to_path_buf(),
            worktree_path: Some(folder),
            is_bare: false,
        };
        (crate::Git::native([]), location)
    }

    fn hold(location: &RepositoryLocation, name: Option<&str>) {
        HELD.set(name.map(|name| location.git_directory.join(name)));
    }

    const NAMES: [&str; 5] = ["HEAD", "refs/heads/main", "packed-refs", "config", "index"];

    #[test]
    fn what_followed_from_a_held_file_is_told_by_its_name_and_a_real_fault_keeps_its_words() {
        let (_, location) = checkout("words");
        let system = std::io::Error::from_raw_os_error(32);
        for name in NAMES {
            hold(&location, Some(name));
            let sentence = sentence(name, "");
            let followed = [
                git_error(format!("fatal: {system}"), 128),
                git_error(format!("fatal: cannot read {name}: {system}"), 128),
                git_error(format!("fatal: could not open 'C:/r/.git/{name}': it is in use.\r\n"), 128),
                git_error(format!("fatal: reference '{name}' not found"), 128),
            ];
            for error in followed {
                assert_eq!(told(&location, error).to_string(), format!("fatal: {sentence}."));
            }
            let read =
                told(&location, unsupported_error("read it", "HEAD does not point to a commit (an unborn branch)"));
            assert_eq!(read.to_string(), format!("Simple Git Desktop can't read it yet: {sentence}."));
            for real in [
                "fatal: a branch named 'side' already exists".to_string(),
                format!("The branch was switched. a.txt could not be written ({system})"),
                format!("fatal: {name} was changed. The other files were not."),
            ] {
                let said = told(&location, git_error(real.clone(), 7));
                assert_eq!(said.to_string(), format!("{real}\nAlso {sentence}."));
                assert_eq!(said.downcast_ref::<GitError>().unwrap().exit_code, 7);
            }
            let kept = format!("fatal: {}", super::sentence(name, " Nothing was fetched."));
            assert_eq!(told(&location, git_error(kept.clone(), 128)).to_string(), kept);
            assert!(told(&location, crate::cancel::Cancelled.into()).is::<crate::cancel::Cancelled>());
        }
        hold(&location, None);
        assert_eq!(
            told(&location, git_error("fatal: reference 'HEAD' not found", 128)).to_string(),
            "fatal: reference 'HEAD' not found"
        );
        let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
    }

    /// The file is broken so that the operation fails, and counts as held.
    #[test]
    fn a_status_and_a_write_that_fail_name_the_held_file() {
        let test = "held_file::tests::a_status_and_a_write_that_fail_name_the_held_file";
        crate::network_stage::in_own_process(test, failing_operations_name_the_held_file);
    }

    fn failing_operations_name_the_held_file() {
        for name in NAMES {
            let (git, location) = checkout("wired");
            hold(&location, Some(name));
            let write = |error: anyhow::Error| {
                git.in_write_lock(&location, crate::WriteKind::Commit, &crate::Cancel::new(), None, || {
                    Err::<(), _>(error)
                })
            };
            let said = write(git_error(format!("fatal: reference '{name}' not found"), 128)).unwrap_err().to_string();
            assert_eq!(said, format!("fatal: {}.", sentence(name, "")));
            // an operation that works says nothing
            assert!(
                git.in_write_lock(&location, crate::WriteKind::Commit, &crate::Cancel::new(), None, || Ok(())).is_ok()
            );
            assert!(git.status(&location).is_ok(), "{name}");

            let index = location.git_directory.join("index");
            std::fs::write(&index, "no index").unwrap();
            let error = git.status_or_refusal(&location).unwrap_err();
            let busy = crate::errors::busy(&error).unwrap_or_else(|| panic!("{name}: {error:#}"));
            assert_eq!(busy.reason, format!("it holds {name} in the repository's folder open"));
            let shown = git.status_without_changes(&location, error);
            match name {
                "index" | "packed-refs" => {
                    let shown = shown.unwrap();
                    assert_eq!((shown.branch.as_deref(), shown.changes.len()), (Some("main"), 0));
                    assert!(shown.head.is_some());
                    let refused = shown.refused.unwrap();
                    assert!(
                        refused.contains("Another program") && refused.contains(&format!("holds {name}")),
                        "{refused}"
                    );
                }
                _ => assert!(crate::errors::busy(&shown.unwrap_err()).is_some(), "{name}"),
            }
            // a real fault, once nothing is held: refused with its own words, as before
            hold(&location, None);
            let refused = git.status_or_refusal(&location).unwrap().refused.unwrap();
            assert!(!refused.contains("nother program"), "{refused}");
            let other = busy_error("status", "the index changed while it was read");
            assert!(git.status_without_changes(&location, other).is_err());
            let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
        }
    }

    #[test]
    fn a_held_packed_refs_leaves_the_branch_and_never_makes_it_an_unborn_one() {
        let test = "held_file::tests::a_held_packed_refs_leaves_the_branch_and_never_makes_it_an_unborn_one";
        crate::network_stage::in_own_process(test, without_packed_refs);
    }

    /// The upstream is only in packed-refs, which cannot be read; the branch has a file of its own, or has none.
    fn without_packed_refs() {
        for has_file in [true, false] {
            let (_, location) = checkout("packed");
            let folder = &location.git_directory;
            let loose = folder.join("refs/heads/main");
            let id = std::fs::read_to_string(&loose).unwrap().trim().to_string();
            let packed = folder.join("packed-refs");
            std::fs::write(&packed, format!("{id} refs/heads/main\n{id} refs/remotes/origin/main\n")).unwrap();
            let config = std::fs::read_to_string(folder.join("config")).unwrap();
            let more = "[remote \"origin\"]\n\turl = x\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
                        [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n";
            std::fs::write(folder.join("config"), config + more).unwrap();
            if !has_file {
                std::fs::remove_file(&loose).unwrap();
            }
            #[cfg(unix)]
            std::fs::set_permissions(&packed, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
            if std::fs::read(&packed).is_ok() {
                return; // (an account that may read every file)
            }
            hold(&location, Some("packed-refs"));
            // (what a handle kept from before is not asked: there is none)
            let git = crate::Git::native([]);
            let busy = busy_error("status", "it holds packed-refs in the repository's folder open");
            match git.status_without_changes(&location, busy) {
                Ok(shown) => {
                    assert!(has_file, "a branch whose commit is not known: {shown:?}");
                    assert_eq!((shown.branch.as_deref(), shown.head), (Some("main"), Some(id)));
                    assert_eq!(shown.upstream.as_deref(), Some("origin/main"));
                    assert!(shown.refused.unwrap().contains("holds packed-refs"));
                }
                Err(error) => assert!(!has_file && crate::errors::busy(&error).is_some(), "{error:#}"),
            }
            let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
        }
    }
}
