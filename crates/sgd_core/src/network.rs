//! Network operations: clone, fetch, pull, push and the remote's web page. Port of the network members of
//! `GitRepository.cs` (the plain overloads) and `GitRepository.Operations.cs` (the overloads with progress).
//!
//! Every function blocks; call it from a background thread. Progress goes to the `progress` function on the calling
//! thread. Cancelling `cancel` stops the transfer while it can be stopped (see `Progress::can_cancel`) and the call
//! returns a cancellation (`is_cancelled`); references are updated atomically or not at all.

use crate::Git;
use crate::cancel::{Cancel, Cancelled, invalid_argument};
use crate::model::{PushPlan, PushTarget, RemoteRewrite, RepositoryLocation};
use crate::mutation::Mutation;
use crate::network_ssh_address::Address;
use crate::parse::lines;
use crate::process::{full_path, git_error};
use crate::progress::{Progress, TrackedOperation};
use crate::repository::require_worktree;
use crate::transport::{AuthenticationProfiles, GitAuthentication, Url, authentication_for};
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::fs;
use std::path::Path;

/// The engine opens no repository whose real path is not text (`native_open`), so it makes none there: the clone would be
/// complete, and of no use. `path` need not exist; the closest folder above it that does says where it will be.
fn refuse_a_place_that_is_not_text(path: &Path) -> Result<()> {
    let real = path.ancestors().find_map(|folder| fs::canonicalize(folder).ok());
    if path.to_str().is_some() && real.as_deref().is_none_or(|real| real.to_str().is_some()) {
        return Ok(());
    }
    Err(crate::process::unsupported_error(
        "clone",
        format!(
            "the path of the new repository, {}, is not UTF-8 text; nothing was sent and nothing was made",
            real.as_deref().unwrap_or(path).display()
        ),
    ))
}

/// What to say about an http address that carries a password, or (`password` false) a query: neither is kept in a remote.
pub fn address_with_a_secret(password: bool) -> &'static str {
    if password {
        "Leave the password out of the address. The app asks for it when the server does."
    } else {
        "Leave everything from \"?\" on out of the address."
    }
}

/// The refusal of a push to an upstream that is not the one the person was shown.
pub(crate) fn upstream_changed(branch: &str) -> anyhow::Error {
    git_error(format!("The upstream of {branch} changed meanwhile; nothing was sent."), 1)
}

/// Plain or with progress: the two C# overload families share their steps.
#[derive(Clone, Copy)]
enum Flavour<'a> {
    Plain,
    Tracked(Option<&'a dyn Fn(Progress)>),
}

impl Flavour<'_> {
    /// The same, with another receiver for the progress.
    fn reporting<'b>(self, progress: Option<&'b dyn Fn(Progress)>) -> Flavour<'b> {
        match self {
            Flavour::Tracked(_) => Flavour::Tracked(progress),
            Flavour::Plain => Flavour::Plain,
        }
    }
}

impl Git {
    /// Fetch; cancellation stops the transfer (C#: `FetchAsync(repository, token, authentication)`).
    pub fn fetch(
        &self,
        location: &RepositoryLocation,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        self.fetch_flavoured(location, Flavour::Plain, cancel, authentication).map(|_| ())
    }

    /// Fetch with progress (C#: `FetchAsync(repository, progress, token, authentication)`).
    pub fn fetch_with_progress(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        self.fetch_flavoured(location, Flavour::Tracked(progress), cancel, authentication).map(|_| ())
    }

    /// Fetch with progress that also says what it left out: the lines of a notice to show beside the result (references
    /// whose names are not text cannot be written and are not fetched). Empty where a Git program fetched.
    pub fn fetch_noticing(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        self.fetch_flavoured(location, Flavour::Tracked(progress), cancel, authentication)
    }

    fn fetch_flavoured(
        &self,
        location: &RepositoryLocation,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let progress = match flavour {
            Flavour::Tracked(progress) => progress,
            Flavour::Plain => None,
        };
        crate::network_retry::repeating(cancel, progress, |progress| {
            self.fetch_once(location, flavour.reporting(progress), cancel, authentication)
        })
    }

    fn fetch_once(
        &self,
        location: &RepositoryLocation,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let progress = match flavour {
            Flavour::Tracked(progress) => progress,
            Flavour::Plain => None,
        };
        self.in_write_lock_with_progress(location, WriteKind::Fetch, cancel, progress, None, || {
            if self.is_native() {
                return self.native_fetch(location, cancel, progress, authentication);
            }
            let directory = location.command_directory();
            let remote = if authentication.is_some_and(|a| !a.is_empty()) {
                self.fetch_remote(directory, Some(cancel))?
            } else {
                None
            };
            let profile = authentication_for(authentication, remote.as_deref());
            let mut args: Vec<&str> = vec!["fetch"];
            if matches!(flavour, Flavour::Tracked(_)) {
                args.push("--progress");
            }
            args.push("--atomic");
            if profile.is_some() {
                args.extend(["--", remote.as_deref().unwrap_or_default()]);
            }
            self.run_remote_command(location, directory, &args, flavour, TrackedOperation::Fetch, cancel, profile)?;
            Ok(Vec::new())
        })
    }

    /// Fast-forward pull (C#: `PullAsync(repository, authentication)`; it has no token).
    pub fn pull(&self, location: &RepositoryLocation, authentication: Option<&AuthenticationProfiles>) -> Result<()> {
        self.pull_flavoured(location, Flavour::Plain, &Cancel::new(), authentication).map(|_| ())
    }

    /// Fast-forward pull with progress. Cancellable during the fetch; the working tree update runs to completion.
    pub fn pull_with_progress(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        self.pull_flavoured(location, Flavour::Tracked(progress), cancel, authentication).map(|_| ())
    }

    /// Pull with progress that also says what its fetch left out (see [`Git::fetch_noticing`]).
    pub fn pull_noticing(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        self.pull_flavoured(location, Flavour::Tracked(progress), cancel, authentication)
    }

    fn pull_flavoured(
        &self,
        location: &RepositoryLocation,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let progress = match flavour {
            Flavour::Tracked(progress) => progress,
            Flavour::Plain => None,
        };
        crate::network_retry::repeating(cancel, progress, |progress| {
            self.pull_once(location, flavour.reporting(progress), cancel, authentication)
        })
    }

    fn pull_once(
        &self,
        location: &RepositoryLocation,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let (progress, lock_cancel) = match flavour {
            Flavour::Tracked(progress) => (progress, Some(cancel)),
            Flavour::Plain => (None, None),
        };
        if self.is_native() {
            let is_tracked = matches!(flavour, Flavour::Tracked(_));
            let mut going = None;
            return self.in_write_lock_with_large_files(location, WriteKind::Pull, cancel, progress, |round| {
                self.native_pull(location, cancel, progress, authentication, is_tracked, round, &mut going)
            });
        }
        self.in_write_lock_with_progress(
            location,
            WriteKind::Pull,
            lock_cancel.unwrap_or(&Cancel::new()),
            progress,
            None,
            || {
                let directory = require_worktree(location)?;
                let remote = if authentication.is_some_and(|a| !a.is_empty()) {
                    self.fetch_remote(&directory, lock_cancel)?
                } else {
                    None
                };
                let profile = authentication_for(authentication, remote.as_deref());
                let mut args: Vec<&str> = Vec::new();
                if profile.is_some() {
                    args.extend(["-c", "fetch.all=false"]);
                }
                args.push("pull");
                if matches!(flavour, Flavour::Tracked(_)) {
                    args.push("--progress");
                }
                args.extend(["--ff-only", "--no-rebase"]);
                self.run_remote_command(location, &directory, &args, flavour, TrackedOperation::Pull, cancel, profile)?;
                Ok(Vec::new())
            },
        )
    }

    /// Push (C#: `PushAsync(repository, branch, firstRemote, authentication)`; it has no token).
    pub fn push(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        first_remote: Option<&str>,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        self.push_flavoured(
            location,
            branch,
            PushTarget::Usual { first_remote },
            Flavour::Plain,
            &Cancel::new(),
            authentication,
        )
        .map(drop)
    }

    /// Push with progress. Cancellable until every object has been sent; the remote then decides.
    pub fn push_with_progress(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        first_remote: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        self.push_noticing(location, branch, first_remote, progress, cancel, authentication).map(drop)
    }

    /// The same, and says what the person has to know after it: large files that were pushed without their content, as
    /// `lfs.allowincompletepush` allows, and what this repository could not note of the push.
    pub fn push_noticing(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        first_remote: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let target = PushTarget::Usual { first_remote };
        self.push_flavoured(location, branch, target, Flavour::Tracked(progress), cancel, authentication)
    }

    /// `push_noticing` to a chosen place.
    pub fn push_to_noticing(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        target: PushTarget<'_>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        self.push_flavoured(location, branch, target, Flavour::Tracked(progress), cancel, authentication)
    }

    fn push_flavoured(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        target: PushTarget<'_>,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        let progress = match flavour {
            Flavour::Tracked(progress) => progress,
            Flavour::Plain => None,
        };
        let branch = &*self.branch_name(location, branch);
        let spelled = match target {
            PushTarget::Usual { first_remote: Some(name) } | PushTarget::Named { remote: name, .. } => {
                Some(self.remote_name(location, name, false))
            }
            _ => None,
        };
        let target = match (target, spelled.as_deref()) {
            (PushTarget::Usual { .. }, name) => PushTarget::Usual { first_remote: name },
            (PushTarget::Named { follow, .. }, Some(remote)) => PushTarget::Named { remote, follow },
            (other, _) => other,
        };
        // (outside of what is repeated, so that nothing is asked or sent twice)
        let notes = crate::network_push_notes::PushNotes::default();
        crate::network_retry::repeating(cancel, progress, |progress| {
            let flavour = flavour.reporting(progress);
            crate::lfs::upload::rounds(self, location, progress, cancel, &notes.uploads, || {
                self.push_once(location, branch, target, flavour, cancel, authentication, &notes)
            })
        })?;
        Ok(notes.lines())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_once(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        target: PushTarget<'_>,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
        notes: &crate::network_push_notes::PushNotes,
    ) -> Result<()> {
        let (progress, lock_cancel) = match flavour {
            Flavour::Tracked(progress) => (progress, Some(cancel)),
            Flavour::Plain => (None, None),
        };
        self.in_write_lock_with_progress(
            location,
            WriteKind::Push,
            lock_cancel.unwrap_or(&Cancel::new()),
            progress,
            None,
            || {
                if self.is_native() {
                    return self.native_push(location, branch, target, cancel, progress, authentication, notes);
                }
                let directory = require_worktree(location)?;
                let (remote, follow) = match target {
                    PushTarget::Named { remote, follow } => (remote, follow),
                    PushTarget::Usual { first_remote } => {
                        if let Some(tracking) = self.find_upstream_cancellable(&directory, branch, lock_cancel)? {
                            return self.push_refspec(
                                location,
                                &directory,
                                &tracking.remote,
                                &format!("refs/heads/{branch}:{}", tracking.remote_ref),
                                flavour,
                                cancel,
                                authentication,
                            );
                        }
                        let Some(remote) = first_remote.filter(|r| !r.trim().is_empty()) else {
                            return Err(git_error("Choose a remote to publish this branch.", -1));
                        };
                        (remote, true)
                    }
                    PushTarget::Shown { remote, reference } => {
                        let tracking = self.find_upstream_cancellable(&directory, branch, lock_cancel)?;
                        if !tracking.is_some_and(|it| it.remote == remote && it.remote_ref == reference) {
                            return Err(upstream_changed(branch));
                        }
                        return self.push_refspec(
                            location,
                            &directory,
                            remote,
                            &format!("refs/heads/{branch}:{reference}"),
                            flavour,
                            cancel,
                            authentication,
                        );
                    }
                };
                let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
                let mut args = vec!["push"];
                if matches!(flavour, Flavour::Tracked(_)) {
                    args.push("--progress");
                }
                if follow {
                    args.push("--set-upstream");
                }
                args.extend(["--", remote, &refspec]);
                let profile = authentication_for(authentication, Some(remote));
                self.run_remote_command(location, &directory, &args, flavour, TrackedOperation::Push, cancel, profile)
            },
        )
    }

    /// `git push -- <remote> <refspec>`, with progress where `flavour` asks for it.
    #[allow(clippy::too_many_arguments)]
    fn push_refspec(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        remote: &str,
        refspec: &str,
        flavour: Flavour,
        cancel: &Cancel,
        authentication: Option<&AuthenticationProfiles>,
    ) -> Result<()> {
        let mut args = vec!["push"];
        if matches!(flavour, Flavour::Tracked(_)) {
            args.push("--progress");
        }
        args.extend(["--", remote, refspec]);
        let profile = authentication_for(authentication, Some(remote));
        self.run_remote_command(location, directory, &args, flavour, TrackedOperation::Push, cancel, profile)
    }

    /// Replaces the remote branch with the local one (`git push --force-with-lease=<ref>:<id> -- <remote>
    /// <commit>:<ref>`), with progress. C#: `RewriteRemoteAsync(repository, rewrite, progress, token, authentication)`.
    /// The checks (checkout, upstream, push URL, divergence) run first under the write lock and honour `cancel`; the
    /// push is cancellable until every object is written. A stopped push changes neither repository, and the prepared
    /// rewrite stays valid for a later attempt.
    pub fn rewrite_remote(
        &self,
        location: &RepositoryLocation,
        rewrite: &RemoteRewrite,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<()> {
        self.rewrite_remote_noticing(location, rewrite, progress, cancel, authentication).map(drop)
    }

    /// The same, and says what the person has to know after it: large files that were pushed without their content, as
    /// `lfs.allowincompletepush` allows, and what this repository could not note of the push.
    pub fn rewrite_remote_noticing(
        &self,
        location: &RepositoryLocation,
        rewrite: &RemoteRewrite,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<Vec<String>> {
        let notes = crate::network_push_notes::PushNotes::default();
        crate::network_retry::repeating(cancel, progress, |progress| {
            crate::lfs::upload::rounds(self, location, progress, cancel, &notes.uploads, || {
                self.in_write_lock_with_progress(location, WriteKind::RewriteRemote, cancel, progress, None, || {
                    cancel.check()?;
                    if self.is_native() {
                        return self.native_rewrite_remote(location, rewrite, progress, cancel, authentication, &notes);
                    }
                    let directory = self.verify_remote_rewrite(location, rewrite)?;
                    cancel.check()?;
                    let args: Vec<String> = [
                        "push".to_string(),
                        "--progress".to_string(),
                        format!("--force-with-lease={}:{}", rewrite.remote_ref, rewrite.expected_remote_commit),
                        "--".to_string(),
                        rewrite.remote.clone(),
                        format!("{}:{}", rewrite.local_commit, rewrite.remote_ref),
                    ]
                    .into();
                    self.run_tracked_command(
                        location,
                        &directory,
                        &args,
                        TrackedOperation::Push,
                        progress,
                        Some(cancel),
                        authentication,
                        &[],
                    )
                })
            })
        })?;
        Ok(notes.lines())
    }

    /// One command of a network operation: tracked (progress, phase-aware cancellation) or plain (`RunMutationAsync`).
    #[allow(clippy::too_many_arguments)]
    fn run_remote_command(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        args: &[&str],
        flavour: Flavour,
        operation: TrackedOperation,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<()> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        match flavour {
            Flavour::Tracked(progress) => self.run_tracked_command(
                location,
                directory,
                &args,
                operation,
                progress,
                Some(cancel),
                authentication,
                &[],
            ),
            Flavour::Plain => self.run_mutation_with(
                directory,
                &args,
                &Mutation { interactive: true, cancel: Some(cancel), authentication, ..Default::default() },
            ),
        }
    }

    /// Clones `remote` into `directory` (C#: `CloneAsync(remote, directory, token, authentication)`). Cancelling stops
    /// Git; the new directory is left as Git had it.
    pub fn clone_repository(
        &self,
        remote: &str,
        directory: &Path,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<RepositoryLocation> {
        let (path, parent) = self.check_clone(remote, directory, authentication)?;
        if self.is_native() {
            return self
                .native_clone(remote, &path, &parent, None, cancel, authentication)
                .map(|(location, _)| location);
        }
        let args: Vec<String> = ["clone", "--", remote, &path.to_string_lossy()].map(String::from).into();
        let result = self.run_transport(&parent, &args, Some(cancel), authentication, false, false, None)?;
        result.ensure_success(&[])?;
        self.open(&path)
    }

    /// A clone that also says what the checkout left as it is stored: the lines of a notice for the success (files with
    /// a `filter`, Git LFS, a `working-tree-encoding`: how many, the first few, and for Git LFS that the content was not
    /// downloaded). The clone does not fail because of them. Empty where a Git program checked the files out.
    pub fn clone_repository_noticing(
        &self,
        remote: &str,
        directory: &Path,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<(RepositoryLocation, Vec<String>)> {
        if self.is_native() {
            let (path, parent) = self.check_clone(remote, directory, authentication)?;
            cancel.check()?;
            return self.native_clone(remote, &path, &parent, progress, cancel, authentication);
        }
        Ok((self.clone_repository_with_progress(remote, directory, progress, cancel, authentication)?, Vec::new()))
    }

    /// Clone with progress. Unlike the C# clone, cancellation can clean up only a private transfer directory.
    /// Once the repository moves into place, its first checkout runs to completion like any other local write.
    pub fn clone_repository_with_progress(
        &self,
        remote: &str,
        directory: &Path,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        authentication: Option<&GitAuthentication>,
    ) -> Result<RepositoryLocation> {
        let (path, parent) = self.check_clone(remote, directory, authentication)?;
        cancel.check()?;
        if self.is_native() {
            return self
                .native_clone(remote, &path, &parent, progress, cancel, authentication)
                .map(|(location, _)| location);
        }
        let existed = path.try_exists()?;
        if existed {
            check_empty_destination(&path, None)?;
        }
        // Keep the transfer on the destination's filesystem, including for a mounted empty folder. Reserve the
        // directory exclusively before starting Git. The command still runs in the parent for relative remotes.
        let root = if existed { &path } else { &parent };
        let stage = root.join(format!(".sgd-{}", crate::revisions::unique_name()));
        fs::create_dir(&stage)
            .map_err(|error| git_error(format!("Could not prepare a clone in {}. {error}", root.display()), -1))?;
        let outcome = (|| -> Result<()> {
            let environment = match authentication {
                Some(profile) => profile.command_environment()?.unwrap_or_default(),
                None => Vec::new(),
            };
            // A cancelled local clone may need to clear read-only flags. Keep the source's objects independent.
            let args: Vec<String> =
                ["clone", "--progress", "--no-checkout", "--no-hardlinks", "--", remote, &stage.to_string_lossy()]
                    .map(String::from)
                    .into();
            let args = match authentication {
                Some(profile) => profile.command_arguments(&args),
                None => args,
            };
            let result = self.process().run_tracked(
                &parent,
                &args,
                TrackedOperation::Clone,
                progress,
                Some(cancel),
                true,
                &environment,
            )?;
            result.ok_or(Cancelled)?.ensure_success(&[])?;
            cancel.check()?;
            if let Some(report) = progress {
                report(Progress::phase(Progress::FINISHING, false));
            }
            if existed {
                check_empty_destination(&path, Some(&stage))?;
            } else {
                // A concurrent creator owns the destination, even if it is still empty.
                fs::create_dir(&path).map_err(|error| {
                    git_error(format!("Could not create the destination {}. {error}", path.display()), -1)
                })?;
            }
            fs::rename(stage.join(".git"), path.join(".git")).map_err(|error| {
                git_error(format!("Could not move the cloned repository into {}. {error}", path.display()), -1)
            })?;
            Ok(())
        })();
        if outcome.is_err() && stage.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
            remove_clone(&stage.join(".git"));
        }
        if let Err(error) = fs::remove_dir(&stage)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let reason = outcome.as_ref().err().map_or_else(
                || format!("The repository is in {} but checkout has not started.", path.display()),
                |error| error.to_string(),
            );
            return Err(git_error(format!("{reason} Could not remove {}. {error}", stage.display()), -1));
        }
        outcome?;

        // Checkout in the real destination so that filters and hooks see the final path. Git refuses colliding
        // untracked files even when ignored. An unborn HEAD has no tree to check out.
        let checkout = (|| -> Result<RepositoryLocation> {
            let location = self.open(&path)?;
            if self.resolve_tip(&location)?.is_some() {
                let args = ["checkout", "--progress", "--no-overwrite-ignore", "HEAD", "--"].map(String::from);
                self.run_tracked_command(
                    &location,
                    &path,
                    &args,
                    TrackedOperation::Local,
                    progress,
                    None,
                    authentication,
                    &[],
                )?;
            }
            Ok(location)
        })();
        checkout.map_err(|error| {
            git_error(format!("The repository was cloned to {} but checkout failed.\n\n{error}", path.display()), -1)
        })
    }

    /// The checks both clones make before they start: the address, the parent folder and the profile. Returns the
    /// full path of the new checkout and its parent.
    fn check_clone(
        &self,
        remote: &str,
        directory: &Path,
        authentication: Option<&GitAuthentication>,
    ) -> Result<(std::path::PathBuf, std::path::PathBuf)> {
        if remote.trim().is_empty() {
            return Err(invalid_argument("The value cannot be an empty string or composed entirely of whitespace."));
        }
        if let Some(url) = Url::parse(remote)
            && matches!(url.scheme.as_str(), "http" | "https")
            && (url.user_info.contains(':') || !url.query.is_empty())
        {
            return Err(invalid_argument(address_with_a_secret(url.user_info.contains(':'))));
        }
        let path = full_path(directory);
        let parent = path.parent().ok_or_else(|| invalid_argument("Choose a parent folder."))?.to_path_buf();
        // The built-in engine starts no SSH client, so a profile's client program is unused there; the profile is
        // checked against the address when the connection is made.
        if let Some(profile) = authentication
            && !self.is_native()
        {
            profile.validate(remote)?;
        }
        if self.is_native() {
            refuse_a_place_that_is_not_text(&path)?;
        }
        Ok((path, parent))
    }

    /// What has to be known of a push of `branch` before it is made: whether to ask, and the remote the push settings
    /// name. Only reads.
    pub fn push_plan(&self, location: &RepositoryLocation, branch: &str) -> Result<PushPlan> {
        let branch = &*self.branch_name(location, branch);
        self.native_push_plan(location, branch)
    }

    /// The names of the repository's remotes (`git remote`).
    pub fn list_remotes(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        if self.is_native() {
            return self.native_list_remotes(location);
        }
        let result = self.run(location.command_directory(), &["remote"])?;
        result.ensure_success(&[])?;
        Ok(lines(&result.output).into_iter().map(String::from).collect())
    }

    /// The remotes the built-in engine cannot name, because their names are not UTF-8 text, as they can be shown. They are
    /// not in [`Git::list_remotes`]: a name with a replaced byte is another remote's.
    pub fn unusable_remotes(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        if self.is_native() { self.native_unusable_remotes(location) } else { Ok(Vec::new()) }
    }

    /// The web page of a branch's remote: the tracked remote's, else `origin`, else the first remote (C#:
    /// `GetRemotePageAsync`). The address is an absolute URL as text; None when the remote has no web page.
    pub fn get_remote_page(&self, location: &RepositoryLocation, branch: Option<&str>) -> Result<Option<String>> {
        if self.is_native() {
            return self.native_get_remote_page(location, branch);
        }
        let mut remote: Option<String> = None;
        if let Some(branch) = branch {
            let key = format!("branch.{branch}.remote");
            let tracking = self.run(location.command_directory(), &["config", "--get", &key])?;
            tracking.ensure_success(&[1])?;
            remote = if tracking.exit_code == 0 { Some(tracking.output.trim().to_string()) } else { None };
        }
        if remote.as_deref().is_none_or(|r| r.is_empty() || r == ".") {
            let remotes = self.list_remotes(location)?;
            remote = if remotes.iter().any(|r| r == "origin") {
                Some("origin".to_string())
            } else {
                remotes.first().cloned()
            };
        }
        match remote {
            None => Ok(None),
            Some(remote) => self.get_remote_page_for(location, &remote),
        }
    }

    /// The web page of one remote (C#: `GetRemotePageForAsync`): an HTTPS address from an http, https or ssh URL or
    /// from `user@host:owner/repo`, without credentials, query and the `.git` suffix.
    pub fn get_remote_page_for(&self, location: &RepositoryLocation, remote: &str) -> Result<Option<String>> {
        if self.is_native() {
            return Ok(remote_page(self.native_remote_url(location, remote)?.trim()));
        }
        let result = self.run(location.command_directory(), &["remote", "get-url", "--", remote])?;
        result.ensure_success(&[])?;
        Ok(remote_page(result.output.trim()))
    }
}

/// The web address of a remote URL (see `Git::get_remote_page_for`).
pub(crate) fn remote_page(value: &str) -> Option<String> {
    if let Some(url) = Url::parse(value)
        && matches!(url.scheme.as_str(), "http" | "https" | "ssh")
    {
        let path = escape_path(&strip_git_suffix(&url.path));
        return Some(if url.scheme == "ssh" {
            format!("https://{}{path}", ssh_server(value)?)
        } else {
            // `Uri` leaves the default port out.
            let port = url.port.filter(|port| Some(*port) != url.default_port());
            match port {
                Some(port) => format!("{}://{}:{port}{path}", url.scheme, url.host),
                None => format!("{}://{}{path}", url.scheme, url.host),
            }
        });
    }
    ssh_server(value)?;
    let at = value.find('@')?;
    let colon = value[at + 1..].find(':')? + at + 1;
    if colon == value.len() - 1 || !is_host_name(&value[at + 1..colon]) {
        return None;
    }
    let path = strip_git_suffix(&value[colon + 1..]);
    let path = if path.starts_with('/') { path } else { format!("/{path}") };
    Some(format!("https://{}{}", value[at + 1..colon].to_ascii_lowercase(), escape_path(&path)))
}

/// The server that a connection to this address goes to, as a web address has it.
fn ssh_server(value: &str) -> Option<String> {
    let address = Address::taken_apart(value).ok().filter(|_| crate::one_server::names_one_server(value));
    let host = match &address {
        Some(address) => address.user_and_host().1.to_ascii_lowercase(),
        // (without a path)
        None => Url::parse(value).filter(|_| crate::one_server::names_one_server(value))?.host,
    };
    Some(if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host })
}

/// C#: `StripGitSuffix`.
fn strip_git_suffix(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.len().checked_sub(4) {
        Some(start) if trimmed.is_char_boundary(start) && trimmed[start..].eq_ignore_ascii_case(".git") => {
            trimmed[..start].to_string()
        }
        _ => trimmed.to_string(),
    }
}

/// The characters `UriBuilder.Path` escapes: spaces, controls, non-ASCII and the few that cannot stand in a path.
fn escape_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for byte in path.replace('\\', "/").bytes() {
        if byte <= 0x20 || byte >= 0x7F || matches!(byte, b'"' | b'<' | b'>' | b'^' | b'`' | b'{' | b'|' | b'}') {
            escaped.push_str(&format!("%{byte:02X}"));
        } else {
            escaped.push(byte as char);
        }
    }
    if escaped.is_empty() { "/".to_string() } else { escaped }
}

/// `Uri.CheckHostName(name) != Unknown`: a DNS name, an IPv4 address or a bracketed IPv6 address.
fn is_host_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    if let Some(inner) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let labels: Vec<&str> = name.strip_suffix('.').unwrap_or(name).split('.').collect();
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// `stage`: the staging folder in `path`, which may be written another way (through a link, or with short names of
/// Windows): it and its marker are told by their names.
pub(crate) fn check_empty_destination(path: &Path, stage: Option<&Path>) -> Result<()> {
    let marker = stage.map(crate::network_stage::marker_of);
    let ours = [stage, marker.as_deref()].map(|file| file.and_then(Path::file_name));
    for entry in fs::read_dir(path)? {
        if !ours.contains(&Some(&entry?.file_name())) {
            return Err(git_error("The destination is no longer empty. Choose an empty folder.", -1));
        }
    }
    Ok(())
}

/// Retry while a cancelled process releases its files. Never empty the clone dialog's destination.
pub(crate) fn remove_clone(path: &Path) {
    for _ in 0..10 {
        if !path.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
            return;
        }
        // `remove_dir_all` removes a read-only file by itself (Windows 10 and later, as `remove_file` does), and never
        // changes the attribute of another name of a file that has several: no attribute is touched here.
        if fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_pages_are_web_addresses() {
        let page = |url: &str| remote_page(url);
        assert_eq!(
            page("git@github.com:example/worktree-client.git").as_deref(),
            Some("https://github.com/example/worktree-client")
        );
        assert_eq!(page("https://github.com/example/repo.git").as_deref(), Some("https://github.com/example/repo"));
        assert_eq!(
            page("https://user:secret@github.com/example/repo.git?x=1#y").as_deref(),
            Some("https://github.com/example/repo")
        );
        assert_eq!(
            page("ssh://git@example.com:2222/owner/repo.git").as_deref(),
            Some("https://example.com/owner/repo")
        );
        assert_eq!(page("https://example.com:443/owner/repo/").as_deref(), Some("https://example.com/owner/repo"));
        assert_eq!(page("http://example.com:8080/owner/repo").as_deref(), Some("http://example.com:8080/owner/repo"));
        assert_eq!(page("https://example.com").as_deref(), Some("https://example.com/"));
        assert_eq!(page("ssh://[git@example.com]:22/a").as_deref(), Some("https://example.com/a"));
        assert_eq!(page("ssh://git@[::1]:22/a").as_deref(), Some("https://[::1]/a"));
        assert_eq!(page("ssh://example.com").as_deref(), Some("https://example.com/"));
        assert_eq!(page("example.com:a@example.org:b").as_deref(), None);
        assert_eq!(page("git@example.com:").as_deref(), None);
        assert_eq!(page("git@:owner/repo").as_deref(), None);
        assert_eq!(page("/srv/git/repo.git").as_deref(), None);
        assert_eq!(page("C:\\remote\\repo").as_deref(), None);
    }
}
