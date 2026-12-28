//! The checkout and repository reads of `Git`: open, status, tip, worktrees, branches and the configured identity.
//! Split out of `lib.rs` without a change of behaviour; the C# files are named on each method.

use crate::Git;
use crate::model::*;
use crate::native::{self, ReadOptions, ReadRoute};
use crate::parse::*;
use crate::process::*;
use anyhow::Result;
use std::path::Path;

/// The arguments of the checkout status, in one place: `status_command` reads with them, and the speed-up's warm-up
/// runs exactly the same command so the untracked cache it stores is the one these reads use. C#: `StatusArguments`.
///
/// `--ignore-submodules=dirty`: a submodule whose recorded commit moved is still a change, but Git does not run a
/// status inside each submodule (seconds per large submodule); `has_changes_inside` reads that afterwards.
/// `status.showUntrackedFiles=all` (for this command only): Git uses the untracked cache for `--untracked-files=all`
/// only when the configured mode is "all" too. It is not set on the recursive read:
/// Git passes `-c` options on to the status it runs inside each submodule.
pub fn status_arguments(submodule_content: bool) -> &'static [&'static str] {
    if submodule_content {
        &["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"]
    } else {
        &[
            "-c",
            "status.showUntrackedFiles=all",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
            "-z",
        ]
    }
}

/// Runs `read` again, after a growing pause, while it declines for a transient reason (another writer changed the
/// repository under it): at most three more times. A decline that is not transient, and the last transient one, are
/// returned.
pub(crate) fn read_with_retries<T>(
    mut read: impl FnMut() -> Result<T, Decline>,
    pause: std::time::Duration,
) -> Result<T, Decline> {
    let mut retries = 0;
    loop {
        match read() {
            Err(decline) if decline.is_transient() && retries < 3 => {
                retries += 1;
                std::thread::sleep(pause * retries);
            }
            other => return other,
        }
    }
}

/// What a status is read for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    /// It is shown. The trees that the index remembers are believed, as `git status` believes them.
    Showing,
    /// A write or a removal depends on it: every folder of the index is compared with HEAD.
    Deciding,
}

impl For {
    /// Those who ask at the same time share one scan (`scan_gate`), never one of the other kind.
    fn scan_key(self, location: &RepositoryLocation) -> String {
        let folder = location.git_directory.to_string_lossy();
        // (no path has this character)
        if self == For::Showing { format!("{folder}\0shown") } else { folder.into_owned() }
    }
}

impl Git {
    /// C#: `GitRepository.OpenAsync` (rev-parse) gives the checkout's location.
    /// The checkout's own folder with a `.git` directory is answered in-process (no `rev-parse` process), under the
    /// same conditions as the C# `TryReopenWorkspace`; anything else asks Git.
    pub fn open(&self, path: &Path) -> Result<RepositoryLocation> {
        if self.is_native() {
            let locate = || full_path(path).ancestors().find_map(crate::layout::locate);
            let opened = crate::held_file::one_read(locate, || crate::native_open::open(self, path));
            let location = opened.map_err(|error| match locate() {
                Some(location) => crate::held_file::told(&location, error),
                None => error,
            })?;
            self.used("open", true);
            return Ok(location);
        }
        if self.read_options().status != ReadRoute::Command
            && let Some(location) = native::try_open(self, path)
        {
            self.used("open", true);
            return Ok(location);
        }
        self.used("open", false);
        let path = full_path(path);
        let info = self.run(
            &path,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--absolute-git-dir",
                "--is-bare-repository",
                "--is-inside-work-tree",
                "--show-toplevel",
            ],
        )?;
        let values = lines(&info.output);
        if info.exit_code == 128 && values.len() == 4 && values[2] == "true" && values[3] == "false" {
            return Ok(RepositoryLocation {
                common_directory: path_of(values[0]),
                git_directory: path_of(values[1]),
                worktree_path: None,
                is_bare: true,
            });
        }
        info.ensure_success(&[])?;
        if values.len() == 5 && values[2] == "false" && values[3] == "true" {
            return Ok(RepositoryLocation {
                common_directory: path_of(values[0]),
                git_directory: path_of(values[1]),
                worktree_path: Some(path_of(values[4])),
                is_bare: false,
            });
        }
        Err(git_error("Open a checkout directory or a bare repository.", -1))
    }

    /// C#: `ReadWorkspaceStatusAsync` (porcelain v2 with branch headers; the libgit2 route when the index has at
    /// most 12,000 entries, with RouteSelector's rules). `Change` order is Git's.
    ///
    /// This is the one to ask before a write or a removal. It compares every folder of the index with HEAD and believes no tree
    /// that the index remembers: with a wrong one a worktree with a staged change would look clean, and be deleted
    /// (`what_decides_about_a_worktree_a_stash_and_a_switch_sees_what_is_staged`). What is only shown takes
    /// [`status_or_refusal`](Self::status_or_refusal) or [`status_since_or_refusal`](Self::status_since_or_refusal).
    pub fn status(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status(location, For::Deciding)
    }

    fn read_status(&self, location: &RepositoryLocation, reads: For) -> Result<RepositoryStatus> {
        if self.is_native() {
            let read = crate::held_file::one_read(|| Some(location.clone()), || self.status_native(location, reads));
            return read.map_err(|error| crate::held_file::told_status(location, error));
        }
        let started = std::time::Instant::now();
        let options = self.read_options();
        let key = location.git_directory.to_string_lossy().to_string();
        let native_allowed = location.worktree_path.is_some() && self.use_native_status(location, options);
        if native_allowed {
            let status = match native::read_status(self, location) {
                Ok(status) if status.unread.is_empty() => Some(status),
                // The command Git answers whole: a file the in-process read left out is Git's to read.
                Ok(_) => None,
                Err(decline) => {
                    if std::env::var_os("SGD_CORE_TRACE").is_some() {
                        eprintln!("  [status] the in-process read declined: {decline}");
                    }
                    None
                }
            };
            self.engine().routes.record(
                &key,
                true,
                if status.is_some() { started.elapsed().as_secs_f64() * 1000.0 } else { f64::INFINITY },
            );
            if let Some(status) = status {
                self.used("status", true);
                return Ok(status);
            }
        }
        let started = std::time::Instant::now();
        let status = self.status_command(location)?;
        self.used("status", false);
        if location.worktree_path.is_some() {
            self.engine().routes.record(&key, false, started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(status)
    }

    /// `status`, read again only where `journal` (what a watch of the working folder saw since the last call for this
    /// checkout) says something changed; the rest is the last answer's. Anything the journal cannot vouch for (another
    /// index, HEAD or configuration, a lost event, a journal that does not start where the last answer was read) is a
    /// full read, so the answer is always the full read's. `last_route("status")` is `"incremental"` when only the
    /// journal's paths were read. A command-route instance without the in-process status reads `status`. A working
    /// folder on a network drive or share is always read in full: its change notifications are not to be trusted
    /// (design note `speedup-native`, 3.6).
    pub fn status_since(
        &self,
        location: &RepositoryLocation,
        journal: &crate::WatchJournal,
    ) -> Result<RepositoryStatus> {
        let Some(worktree) = &location.worktree_path else {
            return self.read_status(location, For::Showing);
        };
        let untrusted;
        let journal = if journal.paths.is_some() && crate::speed_up::is_network_path(worktree) {
            untrusted = crate::WatchJournal { paths: None, ..journal.clone() };
            &untrusted
        } else {
            journal
        };
        let route = |incremental: bool| if incremental { "incremental" } else { "native" };
        if self.is_native() {
            if self.read_options().status == ReadRoute::Command {
                return self.read_status(location, For::Showing);
            }
            let ask = || {
                let key = For::Showing.scan_key(location);
                let incremental = std::cell::Cell::new(false);
                let scanned = self.engine().scans.run(&key, |stop| {
                    read_with_retries(
                        || native::read_status_since(self, location, journal, stop),
                        std::time::Duration::from_millis(40),
                    )
                    .map(|(status, only_paths)| {
                        incremental.set(only_paths);
                        status
                    })
                });
                match scanned {
                    Ok(status) => {
                        self.used_route("status", route(incremental.get()));
                        Ok(status)
                    }
                    Err(decline) if decline.is_transient() => Err(busy_error("status", decline.reason().to_string())),
                    Err(decline) => Err(unsupported_error("read the status", decline.reason().to_string())),
                }
            };
            let read = crate::held_file::one_read(|| Some(location.clone()), ask);
            return read.map_err(|error| crate::held_file::told_status(location, error));
        }
        if self.use_native_status(location, self.read_options())
            && let Ok((status, incremental)) = native::read_status_since(self, location, journal, &|| false)
            && status.unread.is_empty()
        {
            self.used_route("status", route(incremental));
            return Ok(status);
        }
        self.read_status(location, For::Showing)
    }

    /// `status`, but a status the built-in engine refuses (`Unsupported`) still opens the checkout: HEAD, the branch,
    /// the upstream and the operation are read without the working folder, and `refused` carries the reason for
    /// Changes to show. Any other failure is returned as it is. It is for what is shown: a folder whose tree the index remembers
    /// is not compared with HEAD again, as in `git status`.
    pub fn status_or_refusal(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.or_refusal(location, self.read_status(location, For::Showing))
    }

    /// `status_or_refusal` read with `status_since`: only the journal's paths again when it can vouch for the rest.
    pub fn status_since_or_refusal(
        &self,
        location: &RepositoryLocation,
        journal: &crate::WatchJournal,
    ) -> Result<RepositoryStatus> {
        self.or_refusal(location, self.status_since(location, journal))
    }

    /// For an open whose status stays `Busy` because another program holds the index, packed-refs or the upstream's file: HEAD,
    /// the branch and the upstream, no changes, and the reason in `refused`, as `status_or_refusal` gives it for a status that is
    /// not supported.
    /// `error` itself for every other one: when `HEAD`, its branch or the configuration is held, and when the branch has its commit
    /// only in the held packed-refs, because that would read as a branch without commits.
    pub fn status_without_changes(
        &self,
        location: &RepositoryLocation,
        error: anyhow::Error,
    ) -> Result<RepositoryStatus> {
        use crate::held_file::Held;
        let held = if self.is_native() { crate::held_file::leaves_the_branch(location, &error) } else { None };
        let Some(held) = held else { return Err(error) };
        // (the status has waited for it)
        let _wait = crate::held_file::no_wait();
        match native::read_status_basics(self, location, format!("{error:#}"), held != Held::Index) {
            Ok(status) if held == Held::Index || status.head.is_some() => Ok(status),
            _ => Err(error),
        }
    }

    fn or_refusal(&self, location: &RepositoryLocation, read: Result<RepositoryStatus>) -> Result<RepositoryStatus> {
        match read {
            Err(error) if self.is_native() && unsupported(&error).is_some() => {
                native::read_status_basics(self, location, format!("{error:#}"), false).map_err(|_| error)
            }
            other => other,
        }
    }

    /// The status of the built-in engine: in-process, or `Unsupported` with the reason it declined. There is no
    /// command route to fall back to, and no answer is guessed.
    fn status_native(&self, location: &RepositoryLocation, reads: For) -> Result<RepositoryStatus> {
        let options = self.read_options();
        if options.status == ReadRoute::Command {
            return Err(unsupported_error(
                "read the status",
                "the read is set to the command-line route, which is turned off",
            ));
        }
        let Some(worktree) = &location.worktree_path else {
            // A bare repository has no working folder: its status is the tip.
            let head = self.resolve_tip(location)?;
            self.used("status", true);
            return Ok(RepositoryStatus { head, ..Default::default() });
        };
        let _ = worktree;
        // a refresh: the buttons follow what another program replaced since the repository was opened
        self.look_for_substituted(&location.common_directory, None);
        // A race with another writer is retried a few times, then reported as `Busy` (try again): a transient
        // state is never "not supported", and the next refresh reads the repository again.
        // One scan per checkout at a time with one waiting: a newer request stops an older scan at its next checkpoint.
        let scanned = self.engine().scans.run(&reads.scan_key(location), |stop| {
            read_with_retries(
                || match reads {
                    For::Showing => native::read_shown_status(self, location, stop),
                    For::Deciding => native::read_status_stoppable(self, location, stop),
                },
                std::time::Duration::from_millis(40),
            )
        });
        match scanned {
            Ok(status) => {
                self.used("status", true);
                Ok(status)
            }
            Err(decline) if decline.is_transient() => Err(busy_error("status", decline.reason().to_string())),
            Err(decline) => Err(unsupported_error("read the status", decline.reason().to_string())),
        }
    }

    /// C#: `UseNativeStatus`.
    fn use_native_status(&self, location: &RepositoryLocation, options: ReadOptions) -> bool {
        match options.status {
            ReadRoute::Native => true,
            ReadRoute::Command => false,
            ReadRoute::Auto => {
                native::read_index_header(&location.git_directory.join("index"))
                    .is_some_and(|(_, count)| count <= options.native_status_entry_limit)
                    && self.engine().routes.prefer_native(&location.git_directory.to_string_lossy())
            }
        }
    }

    /// The workspace status on the command route: `git status` without the submodules' content
    /// (`RepositoryStatus::submodule_content` false) unless a configuration sets a submodule ignore rule, where Git's
    /// own answer is read in full (see `can_leave_submodule_content`). C#: the command route of
    /// `ReadWorkspaceStatusAsync`.
    pub fn status_command(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status_command(location, !self.can_leave_submodule_content(location))
    }

    /// `git status` as Git reports it, looking inside every submodule (`RepositoryStatus::submodule_content` true).
    /// C#: `GetStatusAsync(repository, token)`.
    pub fn status_recursive(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status_command(location, true)
    }

    /// C#: `GetStatusAsync(repository, submoduleContent, token)`.
    fn read_status_command(&self, location: &RepositoryLocation, submodule_content: bool) -> Result<RepositoryStatus> {
        let Some(worktree) = &location.worktree_path else {
            let tip = self.resolve_tip(location)?;
            return Ok(RepositoryStatus { head: tip, ..Default::default() });
        };
        let result = self.run(worktree, status_arguments(submodule_content))?;
        result.ensure_success(&[])?;
        let InProgress { operation, merge_heads } = in_progress(&location.git_directory)?;
        let status = parse_status(&result.output, operation)?;
        Ok(RepositoryStatus { merge_heads, submodule_content, ..status })
    }

    /// C#: `ResolveTipAsync`.
    pub fn resolve_tip(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        if self.is_native() {
            return self.resolve_tip_native(location);
        }
        let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
        result.ensure_success(&[1])?;
        Ok(if result.exit_code == 0 { Some(result.output.trim().to_string()) } else { None })
    }

    /// HEAD's commit read in-process: None for an unborn branch.
    fn resolve_tip_native(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        // (the checkout, not the common folder: a linked worktree has a HEAD of its own)
        let lease = self
            .engine()
            .open(self, location.command_directory(), location)
            .ok_or_else(|| unsupported_error("read HEAD", "the repository cannot be opened"))?;
        let repository = lease.repository();
        match repository.head() {
            Ok(head) => match head.peel_to_commit() {
                Ok(commit) => Ok(Some(commit.id().to_string())),
                Err(error) => {
                    Err(unsupported_error("read HEAD", format!("HEAD is not a commit ({})", error.message())))
                }
            },
            Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Ok(None),
            Err(error) => Err(unsupported_error("read HEAD", format!("HEAD cannot be read ({})", error.message()))),
        }
    }

    /// Worktrees for the worktree selector. C#: `ListWorktreesAsync` (`worktree list --porcelain`).
    pub fn worktrees(&self, location: &RepositoryLocation) -> Result<Vec<Worktree>> {
        if self.is_native() {
            return Ok(self.read_inventory(location, None)?.worktrees.as_ref().clone());
        }
        let result = self.run(location.command_directory(), &["worktree", "list", "--porcelain", "-z"])?;
        result.ensure_success(&[])?;
        Ok(parse_worktrees(&result.output))
    }

    /// Local branches for the branch selector, with the worktree that has each checked out.
    /// C#: `ListBranchesAsync` / `BranchReference`.
    pub fn branches(&self, location: &RepositoryLocation) -> Result<Vec<BranchReference>> {
        if self.is_native() {
            return Ok(self.read_inventory(location, None)?.branches.as_ref().clone());
        }
        let result = self.run(
            location.command_directory(),
            &["for-each-ref", "--sort=refname", "--format=%(refname)%00%(worktreepath)", "refs/heads/"],
        )?;
        result.ensure_success(&[])?;
        Ok(parse_branches(&result.output))
    }
    /// `user.name` / `user.email` as Git resolves them for this checkout (the composer's identity). None when
    /// neither is set. C#: `ReadConfiguredAuthorAsync`.
    pub fn identity(&self, location: &RepositoryLocation) -> Result<Option<Identity>> {
        if self.is_native() {
            let identity = self.configured_author(Some(location))?.identity;
            return Ok(if identity.name.is_empty() && identity.email.is_empty() { None } else { Some(identity) });
        }
        let result = self.run(
            location.command_directory(),
            &["config", "--includes", "--null", "--show-scope", "--get-regexp", "^user\\.(name|email)$"],
        )?;
        result.ensure_success(&[1])?;
        let (mut name, mut email) = (String::new(), String::new());
        let fields: Vec<&str> = result.output.split('\0').collect();
        let mut index = 0;
        while index + 1 < fields.len() && !fields[index].is_empty() {
            match fields[index + 1].split_once('\n') {
                Some(("user.name", value)) => name = value.to_string(),
                Some(("user.email", value)) => email = value.to_string(),
                _ => {}
            }
            index += 2;
        }
        Ok(if name.is_empty() && email.is_empty() { None } else { Some(Identity { name, email }) })
    }
}

#[cfg(test)]
mod for_tests {
    use super::*;

    /// Those who ask while a scan of the same key runs get its answer. A removal must not go by the answer of a refresh.
    #[test]
    fn what_decides_has_a_scan_of_its_own() {
        let at = |folder: &str| RepositoryLocation {
            common_directory: folder.into(),
            git_directory: folder.into(),
            worktree_path: None,
            is_bare: true,
        };
        let keys = ["one", "two"].map(|folder| [For::Showing, For::Deciding].map(|reads| reads.scan_key(&at(folder))));
        let keys = keys.concat();
        assert_eq!(keys.iter().collect::<std::collections::HashSet<_>>().len(), 4, "{keys:?}");
    }
}
