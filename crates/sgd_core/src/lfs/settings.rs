//! What `filter=lfs` means in a repository.
//!
//! Git runs what `filter.lfs.*` names, and nothing where git-lfs was never installed: the raw file goes into the
//! history. Here such a file is a Git LFS file all the same (a deliberate difference, `docs/ARCHITECTURE.md`): the app
//! has its own Git LFS, so the program need not be installed. A setting that names another program is the person's own
//! filter, which is not run and not replaced by ours.

use crate::config_value;
use git2::Config;

/// The value of the `filter` attribute this is about.
pub(crate) const FILTER: &str = "lfs";

/// Why the files with `filter=lfs` cannot be converted here as git-lfs would, or None: they can.
pub(crate) fn foreign(config: &Config) -> Option<String> {
    for (part, command) in [("clean", "clean"), ("smudge", "smudge"), ("process", "filter-process")] {
        let name = format!("filter.{FILTER}.{part}");
        match config_value::text(config, &name) {
            Ok(None) => {}
            Ok(Some(value)) if value.trim().is_empty() || runs_git_lfs(&value, command) => {}
            Ok(Some(_)) => return Some(format!("{name} names another program than Git LFS, which is not run")),
            Err(_) => return Some(format!("{name} is not a text that can be read")),
        }
    }
    match config.entries(Some("^lfs\\.extension\\.")) {
        Ok(mut entries) => entries
            .next()
            .is_some()
            .then(|| "lfs.extension names programs that change the content, which are not run".to_string()),
        Err(_) => Some("the settings of Git LFS could not be read".to_string()),
    }
}

/// Whether `value` is git-lfs's own setting: `git-lfs clean -- %f`, `git lfs smudge --skip %f`, `git-lfs filter-process`,
/// also with a path before the program. Anything a shell would act on makes it another program.
fn runs_git_lfs(value: &str, command: &str) -> bool {
    if value.contains(['|', ';', '&', '<', '>', '$', '`', '(', ')', '\n']) {
        return false;
    }
    let value = value.trim();
    let (program, rest) = match value.strip_prefix('"') {
        Some(quoted) => match quoted.split_once('"') {
            Some(parts) => parts,
            None => return false,
        },
        None => value.split_once(' ').unwrap_or((value, "")),
    };
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program).to_ascii_lowercase();
    let mut words = rest.split_whitespace();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "git-lfs" => {}
        "git" if words.next() == Some("lfs") => {}
        _ => return false,
    }
    words.next() == Some(command) && words.all(|word| matches!(word, "--" | "--skip" | "%f" | "\"%f\"" | "'%f'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_git_lfs_itself_is_replaced() {
        for own in ["git-lfs clean -- %f", "git-lfs clean %f", "git lfs clean -- %f", "/opt/x/git-lfs clean -- %f"] {
            assert!(runs_git_lfs(own, "clean"), "{own}");
        }
        assert!(runs_git_lfs("\"C:\\Program Files\\Git LFS\\git-lfs.exe\" smudge --skip -- %f", "smudge"));
        assert!(runs_git_lfs("git-lfs filter-process --skip", "filter-process"));
        for other in [
            "cat",
            "git-lfs smudge -- %f",
            "git-lfs clean -- %f | gzip",
            "my-git-lfs clean -- %f",
            "git clean -- %f",
            "git-lfs clean --other %f",
            "\"git-lfs clean",
            "",
        ] {
            assert!(!runs_git_lfs(other, "clean"), "{other}");
        }
    }

    #[test]
    fn nothing_set_is_ours_and_another_program_or_an_extension_is_not() {
        let folder = std::env::temp_dir().join(format!("simplegit-lfs-settings-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let read = |text: &str| {
            let file = folder.join("config");
            std::fs::write(&file, text).unwrap();
            foreign(&Config::open(&file).unwrap())
        };
        assert_eq!(read(""), None);
        assert_eq!(read("[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tprocess = git-lfs filter-process\n"), None);
        assert!(read("[filter \"lfs\"]\n\tclean = mine %f\n").unwrap().starts_with("filter.lfs.clean"));
        assert!(read("[filter \"lfs\"]\n\tprocess\n").unwrap().starts_with("filter.lfs.process"));
        assert!(read("[lfs \"extension.x\"]\n\tclean = x\n").unwrap().starts_with("lfs.extension"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
