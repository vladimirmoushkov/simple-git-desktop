//! Where a program that is named without a folder is looked for: one lookup for every program the engine starts for the
//! person (ssh, and what signs commits).
//!
//! As Git's `locate_in_PATH`: the folders of `PATH` in their order, the first file that can be executed. An empty or a
//! relative entry means the folder the program is started from. Windows is stricter than Git: there only whole paths count,
//! so that a program lying in a repository is never started for one of the system.

use crate::Git;
use std::path::{Path, PathBuf};

/// The folders of a search, in order.
pub(crate) struct Folders {
    list: Vec<PathBuf>,
    working: Option<PathBuf>,
}

impl Folders {
    /// `before`, the `PATH` of this `Git` value, `after`. `working` is the folder the program will start in; without one the
    /// entries that depend on it are left out.
    pub(crate) fn of(
        git: &Git,
        working: Option<&Path>,
        before: impl IntoIterator<Item = PathBuf>,
        after: impl IntoIterator<Item = PathBuf>,
    ) -> Folders {
        let path = git.variable_os("PATH").unwrap_or_default();
        let entries = if path.is_empty() { Vec::new() } else { std::env::split_paths(&path).collect() };
        let whole = |folder: PathBuf| match working {
            _ if folder.is_absolute() => Some(folder),
            Some(working) if !cfg!(windows) => Some(working.join(folder)),
            _ => None,
        };
        let list = before.into_iter().chain(entries).chain(after).filter_map(whole).collect();
        Folders { list, working: working.map(Path::to_path_buf) }
    }

    /// The folders themselves (a child's own `PATH`).
    pub(crate) fn list(&self) -> &[PathBuf] {
        &self.list
    }

    /// `name` as a whole path. One that names a folder is not looked up: it is seen from the working folder.
    pub(crate) fn find(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        if names_a_folder(name) {
            let path = self.working.as_deref().map_or_else(|| PathBuf::from(name), |working| working.join(name));
            return executable(path);
        }
        self.list.iter().find_map(|folder| executable(folder.join(name)))
    }
}

pub(crate) fn names_a_folder(name: &str) -> bool {
    name.contains(|c| c == '/' || (cfg!(windows) && (c == '\\' || c == ':')))
}

/// `path`, on Windows first with `.exe`, when it can be started.
fn executable(path: PathBuf) -> Option<PathBuf> {
    let mut with_ending = path.clone().into_os_string();
    with_ending.push(".exe");
    let ending = cfg!(windows).then_some(PathBuf::from(with_ending));
    [ending, Some(path)].into_iter().flatten().find(|path| is_program(path))
}

pub(crate) fn is_program(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    file.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_that_are_no_whole_path_need_the_working_folder_and_never_count_on_windows() {
        let here = if cfg!(windows) { "C:\\work" } else { "/work" };
        let whole = if cfg!(windows) { "C:\\tools" } else { "/tools" };
        let path = std::env::join_paths(["", "bin", ".", whole]).unwrap().into_string().unwrap();
        let git = Git::native([("PATH".to_string(), path)]);
        let extra = Path::new(whole).join("more");
        let list = |working| Folders::of(&git, working, [extra.clone()], [extra.clone()]).list().to_vec();
        let only_whole = vec![extra.clone(), PathBuf::from(whole), extra.clone()];
        assert_eq!(list(None), only_whole);
        let here = Path::new(here);
        let expected = if cfg!(windows) {
            only_whole
        } else {
            vec![extra.clone(), here.join(""), here.join("bin"), here.join("."), PathBuf::from(whole), extra.clone()]
        };
        assert_eq!(list(Some(here)), expected);
    }
}
