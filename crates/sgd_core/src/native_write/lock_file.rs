//! The one way this engine creates a file that must not exist yet (a lock, a record, a temporary file).
//!
//! `create_new` answers "already exists" for a file that is not there when the path passes through a junction or a folder
//! link and the process runs in some environments (seen on Windows under a restricted process: every exclusive create,
//! whichever program asks, fails that way through a link while creating the same file through the folder the link
//! points to works, and so do opening and truncating; Git, started from the same shell, is not affected). A lock refused
//! for that reason would be reported as "another program is using this repository" with nothing to remove.
//!
//! [`create_exclusive`] believes "already exists" only when the file can be seen. When it cannot, it creates the file
//! through the resolved folder (still exclusively); when even that is refused for a file that is not there, the error
//! says so and is not `AlreadyExists`.
//!
//! macOS can show a lock that nobody holds: [`super::left_name`].

use std::fs::File;
use std::io;
use std::path::Path;

/// Creates `path` for writing, failing with `AlreadyExists` only when something is at that name.
pub(crate) fn create_exclusive(path: &Path) -> io::Result<File> {
    create_exclusive_with(path, |path| std::fs::OpenOptions::new().write(true).create_new(true).open(path))
}

/// [`create_exclusive`] with the caller's own way of asking for the new file (a mode, a share mode); `create` must ask
/// for exclusive creation. In a repository that is shared the file has its mode before anything is written to it.
pub(crate) fn create_exclusive_with(path: &Path, create: impl Fn(&Path) -> io::Result<File>) -> io::Result<File> {
    let file = create_new_with(path, create)?;
    if let Err(error) = super::sharing::file(&file, path) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(file)
}

fn create_new_with(path: &Path, create: impl Fn(&Path) -> io::Result<File>) -> io::Result<File> {
    let error = match create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => error,
        other => return other,
    };
    if std::fs::symlink_metadata(path).is_ok() {
        // (once more, when it was only a name that the system kept)
        return if super::left_name::given_back(path) { create(path) } else { Err(error) };
    }
    let resolved = path.parent().and_then(|parent| std::fs::canonicalize(parent).ok());
    let (Some(resolved), Some(name)) = (resolved, path.file_name()) else { return Err(error) };
    let through = resolved.join(name);
    match create(&through) {
        Err(second) if second.kind() == io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(&through).is_ok() {
                return Err(second);
            }
            Err(io::Error::other(format!("the system says {} exists, but it is not there ({error})", path.display())))
        }
        other => other,
    }
}

/// Writes the small file `path` so that nobody finds it empty or cut off, also when the process is killed or the disk is
/// full: beside it, and then moved to its place. `flushed`: which one it is, when it may have to be flushed.
pub(crate) fn write_whole(path: &Path, bytes: &[u8], flushed: Option<super::flush::Own>) -> io::Result<()> {
    static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".sgd-{}-{number}", std::process::id()));
    let temporary = path.with_file_name(name);
    let written = create_exclusive(&temporary).and_then(|mut file| {
        io::Write::write_all(&mut file, bytes)?;
        flushed.map_or(Ok(()), |what| super::flush::file(&file, what))?;
        crate::written::close(file, path)
    });
    written
        .and_then(|()| {
            super::index_txn::rename_with_retry(&temporary, path, std::time::Duration::from_millis(300))
                .map_err(|error| io::Error::other(error.message().to_string()))
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder link to `target` at `link` (a junction on Windows, a symbolic link elsewhere).
    fn link_folder(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    fn unlink_folder(link: &Path) {
        #[cfg(windows)]
        let _ = std::fs::remove_dir(link);
        #[cfg(unix)]
        let _ = std::fs::remove_file(link);
    }

    /// Through a real link: made, then seen as held; a plain exclusive create stays exclusive.
    #[test]
    fn a_lock_made_through_a_folder_link_is_made_and_then_held() {
        let top = std::env::temp_dir().join(format!("sgd-lockfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("real")).unwrap();
        assert!(link_folder(&top.join("jn"), &top.join("real")), "a link for the test");
        let file = create_exclusive(&top.join("jn").join("x.lock")).expect("made through the link");
        drop(file);
        assert!(top.join("real").join("x.lock").exists());
        let held = create_exclusive(&top.join("jn").join("x.lock")).expect_err("held");
        assert_eq!(held.kind(), io::ErrorKind::AlreadyExists);
        let held = create_exclusive(&top.join("real").join("x.lock")).expect_err("held");
        assert_eq!(held.kind(), io::ErrorKind::AlreadyExists);
        unlink_folder(&top.join("jn"));
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The answer of the systems that say "exists" for a new file behind a link, simulated: believed only when true.
    #[test]
    fn a_phantom_exists_through_a_link_is_not_a_held_lock() {
        let top = std::env::temp_dir().join(format!("sgd-lockfile-phantom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("real")).unwrap();
        assert!(link_folder(&top.join("jn"), &top.join("real")), "a link for the test");
        let phantom = |path: &Path| {
            if path.components().any(|c| c.as_os_str() == "jn") {
                Err(io::Error::from(io::ErrorKind::AlreadyExists))
            } else {
                std::fs::OpenOptions::new().write(true).create_new(true).open(path)
            }
        };
        let file =
            create_exclusive_with(&top.join("jn").join("HEAD.lock"), phantom).expect("through the resolved path");
        drop(file);
        assert!(top.join("real").join("HEAD.lock").exists());
        let held = create_exclusive_with(&top.join("jn").join("HEAD.lock"), phantom).expect_err("held");
        assert_eq!(held.kind(), io::ErrorKind::AlreadyExists);
        // when even the resolved path says so for a file that is not there, it is no lock held
        let never = |_: &Path| Err(io::Error::from(io::ErrorKind::AlreadyExists));
        let odd = create_exclusive_with(&top.join("jn").join("other.lock"), never).expect_err("refused");
        assert_ne!(odd.kind(), io::ErrorKind::AlreadyExists, "{odd}");
        unlink_folder(&top.join("jn"));
        let _ = std::fs::remove_dir_all(&top);
    }
}
