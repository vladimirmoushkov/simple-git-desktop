//! What `filter=lfs` means in a repository.
//!
//! Git runs what `filter.lfs.*` names, and nothing where git-lfs was never installed: the raw file goes into the
//! history. Here such a file is a Git LFS file all the same (a deliberate difference, `docs/ARCHITECTURE.md`): the app
//! has its own Git LFS, so the program need not be installed. A setting that names another program is the person's own
//! filter, which is not run and not replaced by ours.

use crate::config_value::Choose;
use crate::native_write::config_text;
use crate::{Git, config_value};
use anyhow::Result;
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

/// `git lfs install --skip-smudge`: Git's filter leaves the pointers. (`process` counts before `smudge`, as in Git.)
pub(crate) fn skips_smudge(config: &Config) -> bool {
    let set = |part: &str| {
        config_value::text(config, &format!("filter.{FILTER}.{part}")).ok().flatten().filter(|v| !v.trim().is_empty())
    };
    set("process").or_else(|| set("smudge")).is_some_and(|value| value.split_whitespace().any(|word| word == "--skip"))
}

/// A variable of git-lfs's that says yes (measured: `1`, `true`, `yes`, `on` in any case, and nothing else).
pub(crate) fn is_true(value: &str) -> bool {
    ["1", "true", "yes", "on"].iter().any(|yes| value.eq_ignore_ascii_case(yes))
}

/// `lfs.storage`: the store is elsewhere, which is not followed yet.
pub(crate) fn other_store(config: &Config) -> Option<&'static str> {
    (!matches!(config_value::setting(config, "lfs.storage"), Ok(None))).then_some("lfs.storage")
}

/// A setting that changes which files get their content and that is not followed yet: its name.
/// git-lfs also takes the first two from the repository's `.lfsconfig` (the working file, the index, then HEAD).
pub(crate) fn unread(config: &Config, repo: &git2::Repository) -> Option<String> {
    for name in ["lfs.fetchinclude", "lfs.fetchexclude"] {
        if !matches!(config_value::setting(config, name), Ok(None)) {
            return Some(name.to_string());
        }
    }
    let file = std::path::Path::new(".lfsconfig");
    let working = repo.workdir().and_then(|folder| std::fs::read(folder.join(file)).ok());
    let staged = || {
        let id = repo.index().ok()?.get_path(file, 0)?.id;
        Some(repo.find_blob(id).ok()?.content().to_vec())
    };
    let committed = || {
        let id = repo.head().ok()?.peel_to_tree().ok()?.get_path(file).ok()?.id();
        Some(repo.find_blob(id).ok()?.content().to_vec())
    };
    let text = working.or_else(staged).or_else(committed)?;
    unread_in(&text).map(|name| format!("lfs.{name} in .lfsconfig"))
}

/// The same for the text of a `.lfsconfig`: the key.
pub(crate) fn unread_in(text: &[u8]) -> Option<&'static str> {
    let text = text.to_ascii_lowercase();
    ["fetchinclude", "fetchexclude"].into_iter().find(|name| text.windows(name.len()).any(|w| w == name.as_bytes()))
}

/// A setting by which git-lfs gets large files in another way than from a server that is asked over HTTP: its name.
pub(crate) fn other_transfer(config: &Config) -> Option<String> {
    let mut entries = config.entries(Some("^lfs\\.")).ok()?;
    while let Some(entry) = entries.next() {
        let name = entry.ok()?.name_bytes();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(b".standalonetransferagent") || lower == b"lfs.transfer.enablehrefrewrite" {
            return Some(config_value::shown(name));
        }
    }
    None
}

/// `lfs.concurrenttransfers`: how many large files come or go at a time.
pub(crate) fn transfers_at_once(config: &Config) -> Option<usize> {
    let set = config_value::setting(config, "lfs.concurrenttransfers").ok()??;
    usize::try_from(set.number().ok()?).ok().filter(|number| *number > 0)
}

/// The setting by which git-lfs stops a push of files that somebody else has locked (`lfs.locksverify`), when it says yes:
/// its name. One for the address `url` counts before the general one, and that before the repository's `.lfsconfig`.
pub(crate) fn verifies_locks(config: &Config, lfsconfig: Option<&[u8]>, url: &str) -> Result<Option<String>> {
    if let Some(set) = crate::network_policy::lfs_settings(config, url, "locksverify")?.pop() {
        return Ok(set.flag().refused()?.then(|| set.name.clone()));
    }
    let of_repository = lfsconfig.and_then(|text| config_text::value_of(text, "lfs.locksverify").ok().flatten());
    Ok(of_repository.filter(|value| is_true(value)).map(|_| "lfs.locksverify in .lfsconfig".to_string()))
}

/// `lfs.skipdownloaderrors`: a file whose content can't be had gets its pointer.
pub(crate) fn leaves_pointers(git: &Git, config: &Config) -> bool {
    config_value::variable(git, "GIT_LFS_SKIP_DOWNLOAD_ERRORS")
        .is_ok_and(|value| value.is_some_and(|value| is_true(&value)))
        || config_value::flag(config, "lfs.skipdownloaderrors").is_ok_and(|value| value == Some(true))
}

/// Whether every filter a `.gitattributes` text names is Git LFS's.
pub(crate) fn names_only_lfs(text: &[u8]) -> bool {
    let has = |part: &[u8], word: &[u8]| part.windows(word.len()).any(|w| w == word);
    text.split(|b| *b == b'\n').map(<[u8]>::trim_ascii).filter(|line| !line.starts_with(b"#")).all(|line| {
        !has(line, b"working-tree-encoding")
            && line
                .split(|b| b.is_ascii_whitespace())
                .filter(|word| has(word, b"filter"))
                .all(|word| [&b"filter=lfs"[..], b"-filter", b"!filter"].contains(&word))
    })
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
