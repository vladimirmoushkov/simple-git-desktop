//! The hooks of a repository that is made: by `init` and by a clone. They are the person's own, from the global
//! configuration (`hook.<name>.*`, `core.hooksPath`) or from the template folder. What is cloned brings none: a hook whose
//! program is a file of the new checkout is passed over and named, a known difference from Git, which runs it.
//!
//! `reference-transaction` is told what Git tells it, after the references are there: a hook that refuses takes the new
//! repository back. In a clone Git announces the remote-tracking branches and tags twice, and never how that ended.

use super::commit::transaction_line;
use super::hooks::{HookSet, RefTransaction, Strength, index_changed};
use crate::object_id::Format;
use crate::process::git_error;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, Oid, Reference, Repository, RepositoryInitOptions};
use std::path::{Path, PathBuf};

/// All hooks that Git runs in a clone.
pub(crate) const HOOKS: [&str; 3] = ["reference-transaction", "post-index-change", "post-checkout"];

/// The folder whose files a new repository gets, when the environment or a setting names one; else `options` stay as they
/// are. (libgit2 reads the setting itself, but knows no `~/` in it.)
pub(crate) fn use_template(git: &Git, options: &mut RepositoryInitOptions) -> Result<()> {
    let named = git.variable_os("GIT_TEMPLATE_DIR").filter(|folder| !folder.is_empty()).map(PathBuf::from);
    let folder = match named {
        Some(folder) => Some(folder),
        None => {
            let config = Config::open_default().map_err(|e| super::fatal(&e))?;
            let text = crate::config_value::text(&config, "init.templateDir")
                .map_err(|odd| odd.unsupported("create a repository"))?;
            match text.as_deref().map(|text| (text, text.strip_prefix("~/"))) {
                Some((_, Some(below))) => crate::network_conn::home_directory(git).map(|home| home.join(below)),
                Some((text, None)) => Some(PathBuf::from(text)),
                None => None,
            }
        }
    };
    if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
        options.external_template(true).template_path(&folder).map_err(|e| super::fatal(&e))?;
    }
    Ok(())
}

fn hooks_of(git: &Git, repo: &Repository, operation: &str) -> Result<HookSet> {
    let mut hooks = HookSet::locate(git, repo, operation)?;
    hooks.ensure_runnable(operation, &HOOKS)?;
    hooks.name_git_dir();
    Ok(hooks)
}

fn symbolic(ids: Format, target: &[u8], name: &str) -> RefTransaction {
    let line = [ids.zero_hex().as_bytes(), b" ref:", target, b" ", name.as_bytes(), b"\n"].concat();
    RefTransaction::new(line)
}

fn announce(transaction: RefTransaction, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
    transaction.announce(hooks, cancel)?.committed();
    Ok(())
}

/// HEAD of the repository that `init` has made.
pub(crate) fn after_init(git: &Git, path: &Path, cancel: &Cancel) -> Result<()> {
    let repo = super::open_resolved(path)?;
    let mut hooks = hooks_of(git, &repo, "create a repository")?;
    let head = repo.find_reference("HEAD").map_err(|e| super::fatal(&e))?;
    let Some(target) = head.symbolic_target_bytes() else { return Ok(()) };
    announce(symbolic(super::format_of(&repo)?, target, "HEAD"), &mut hooks, cancel)
}

/// The references of the clone at `path`, which has no files yet. `folder` is where the hooks run.
pub(crate) fn after_fetch(git: &Git, path: &Path, folder: &Path, cancel: &Cancel) -> Result<()> {
    let repo = super::open_resolved(path)?;
    let mut hooks = hooks_of(git, &repo, "clone")?;
    if !hooks.is_active("reference-transaction") {
        return Ok(());
    }
    hooks.run_in(folder);
    let ids = super::format_of(&repo)?;
    let mut fetched: Vec<(Vec<u8>, Oid)> = Vec::new();
    for reference in repo.references().map_err(|e| super::fatal(&e))? {
        let reference: Reference<'_> = reference.map_err(|e| super::fatal(&e))?;
        let name = reference.name_bytes();
        if let Some(id) = reference.target()
            && (name.starts_with(b"refs/remotes/") || name.starts_with(b"refs/tags/"))
        {
            fetched.push((name.to_vec(), id));
        }
    }
    fetched.sort();
    if !fetched.is_empty() {
        let mut lines = Vec::new();
        for (name, id) in &fetched {
            lines.extend([ids.zero_hex().as_bytes(), b" ", id.to_string().as_bytes(), b" ", name, b"\n"].concat());
        }
        let all = RefTransaction::new(lines);
        for _ in 0..2 {
            all.prepare(&mut hooks, cancel)?;
        }
    }
    const DEFAULT: &str = "refs/remotes/origin/HEAD";
    if let Ok(reference) = repo.find_reference(DEFAULT)
        && let Some(target) = reference.symbolic_target_bytes()
    {
        announce(symbolic(ids, target, DEFAULT), &mut hooks, cancel)?;
    }
    let head = repo.find_reference("HEAD").map_err(|e| super::fatal(&e))?;
    let id = repo.refname_to_id("HEAD").ok();
    let Some(target) = head.symbolic_target_bytes() else {
        return announce(RefTransaction::new(transaction_line(ids, None, id, "HEAD")), &mut hooks, cancel);
    };
    announce(symbolic(ids, target, "HEAD"), &mut hooks, cancel)?;
    match (id, std::str::from_utf8(target)) {
        (Some(id), Ok(branch)) => announce(RefTransaction::head_update(None, id, branch), &mut hooks, cancel),
        _ => Ok(()),
    }
}

/// The files are written. Returns the lines for the person about hooks that were passed over; the error of a
/// `post-checkout` that failed, with the clone in place.
pub(crate) fn after_checkout(git: &Git, path: &Path) -> Result<Vec<String>> {
    let repo = super::open_resolved(path)?;
    let Some(head) = repo.refname_to_id("HEAD").ok() else { return Ok(Vec::new()) };
    let mut hooks = hooks_of(git, &repo, "clone")?;
    let passed = hooks.pass_over_files_of_the_checkout(&["post-index-change", "post-checkout"]);
    index_changed(&mut hooks, true);
    let zeros = Format::of_id(head).zero_hex().to_string();
    let arguments = [zeros, head.to_string(), "1".to_string()];
    let ran = hooks.run("post-checkout", &arguments, None, &[], Strength::Reports, &Cancel::new())?;
    if let Some(run) = ran.filter(|run| run.code != 0) {
        return Err(git_error(super::hooks::HookFailed::from(run).to_string(), 1));
    }
    Ok(passed
        .into_iter()
        .map(|hook| format!("The hook {hook} was not run: its program is a file of the repository that was cloned."))
        .collect())
}
