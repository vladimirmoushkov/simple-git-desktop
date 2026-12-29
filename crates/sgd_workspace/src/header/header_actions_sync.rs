//! Port of `Header/HeaderActions.Sync.cs`: sync: fetch, pull, push / publish, rewrite remote branch (PARITY §4), and
//! `SyncTransport` (what a transport runs with).

use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use gpui::{AppContext as _, Context, SharedString};
use sgd_core::{AuthenticationProfiles, Cancel, Git, GitAuthentication, Progress, RemoteRewrite, RepositoryLocation};

use super::header_actions::{CHECKOUT_CHANGED, HeaderActions, parts};
use super::header_actions_branches::noted;
use super::header_dialogs::{PublishDialog, RewriteRemoteDialog};
use super::sync_rules::longest_remote;
use crate::operations::{Beside, Download, OperationError, OperationOptions};
use crate::settings::PathKeys;
use crate::workflow::WorkspaceSession;

/// What a transport runs with: the saved authentication by remote (`profiles`, for Core's fetch, pull and push), the
/// one remote's (`single`) and whether a prompt may open. Core runs every saved mode itself, so no routed Git
/// instance is needed. C#: `SyncTransport.Plan`.
pub struct SyncTransport {
    pub profiles: AuthenticationProfiles,
    pub single: Option<GitAuthentication>,
    pub may_prompt: bool,
}

impl SyncTransport {
    /// Git's answer when a force-with-lease push finds the remote branch moved: "! [rejected] … (stale info)".
    pub fn is_stale_lease(error: &anyhow::Error) -> bool {
        error.to_string().to_lowercase().contains("stale info")
    }
}

/// What a transport does once. It can run again after the person answered a sign-in question, so it is `Fn`.
type Work = Arc<
    dyn Fn(&Git, &RepositoryLocation, &SyncTransport, &dyn Fn(Progress), &Cancel) -> anyhow::Result<()> + Send + Sync,
>;

type PushNotes = Arc<std::sync::Mutex<Vec<String>>>;

/// Which of the three transfers runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Fetch,
    Pull,
    Push,
}

impl HeaderActions {
    /// The saved authentication of the repository for a transport to `remote` (`None`: Git's choice). C#:
    /// `SyncTransport.PlanAsync`.
    fn plan_transport(
        &self,
        session: &WorkspaceSession,
        remote: Option<&str>,
        cx: &gpui::App,
    ) -> anyhow::Result<SyncTransport> {
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let mut profiles = AuthenticationProfiles::new();
        for item in self
            .settings
            .read(cx)
            .current()
            .remote_authentications
            .iter()
            .filter(|item| PathKeys::same(Some(&item.common_directory), Some(&common)))
        {
            match item.authentication.to_core() {
                Ok(core) => {
                    profiles.insert(item.remote.clone(), core);
                }
                // A mode this version does not know stops a transport to that remote (C#: Core refuses it).
                Err(error) if remote == Some(item.remote.as_str()) => return Err(error),
                Err(_) => {
                    profiles.remove(&item.remote);
                }
            }
        }
        let single = remote.and_then(|remote| profiles.get(remote).cloned());
        let may_prompt = self.hooks.may_prompt(single.as_ref(), None);
        Ok(SyncTransport { profiles, single, may_prompt })
    }

    /// The remote of an upstream such as "origin/main" (the longest known remote name that prefixes it).
    pub fn remote_of(&self, session: &WorkspaceSession, upstream: &str) -> Option<String> {
        let common = session.location.common_directory.to_string_lossy().into_owned();
        self.cache
            .remotes(&common)
            .and_then(|remotes| longest_remote(upstream, &remotes))
            .or_else(|| upstream.find('/').filter(|slash| *slash > 0).map(|slash| upstream[..slash].to_string()))
    }

    /// The remote a plain `git fetch` uses: the branch's, the only one, or origin (as Core picks it).
    fn default_remote(&self, session: &WorkspaceSession) -> Option<String> {
        if let Some(upstream) = &session.status.upstream {
            return self.remote_of(session, upstream);
        }
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let remotes = self.cache.remotes(&common)?;
        match remotes.as_slice() {
            [only] => Some(only.clone()),
            names if names.iter().any(|name| name == "origin") => Some("origin".into()),
            _ => None,
        }
    }

    /// Runs a transport of the open repository as a write: the saved authentication of `remote` (`None`: the remote
    /// Git picks), Git's phase and percent in the status row, "Waiting for the server…" while a prompt may be open, and
    /// Cancel until Core says the operation must finish. C#: `RunTransportAsync`.
    #[allow(clippy::too_many_arguments)] // C#'s `RunTransportAsync` takes the same
    fn run_transport(
        &mut self,
        session: &WorkspaceSession,
        remote: Option<String>,
        text: String,
        subject: String,
        work: Work,
        notice: String,
        kind: Transport,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        let options = match kind {
            // (a fetch may start while large files come for another operation)
            Transport::Fetch => OperationOptions::TRANSFER.beside(Beside::Fetch),
            Transport::Pull | Transport::Push => OperationOptions::TRANSFER,
        };
        let remote = remote.or_else(|| self.default_remote(session));
        let plan = self.plan_transport(session, remote.as_deref(), cx);
        let (git, location) = parts(session);
        let clock = self.clock(cx);
        let transport = match plan {
            Ok(transport) => Arc::new(transport),
            // A saved mode this version cannot run: the operation fails at once, as before.
            Err(error) => {
                return self.run_write(text, Some(notice), options, move |_| Err(error), None, cx);
            }
        };
        let engine_git = git.clone();
        self.run_write_with_sign_in(
            text,
            Some(notice),
            options,
            &engine_git,
            Arc::new(move |handle| {
                let may_prompt = transport.may_prompt;
                handle.downloads_for((kind == Transport::Pull).then_some(Download::Pull));
                Self::with_progress(&*clock, handle, &subject, true, may_prompt, |progress, cancel| {
                    work(&git, &location, &transport, progress, cancel)
                })
            }),
            None,
            cx,
        )
    }

    /// Fetch: cancellable while data moves, with the saved authentication per remote and Git's progress.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        // What the fetch left out (references whose names are not text) is said beside the result, as a clone's is.
        let notes: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let sink = notes.clone();
        let task = self.run_transport(
            &session,
            None,
            "Fetching…".into(),
            "Fetching".into(),
            Arc::new(move |git, location, transport, progress, cancel| {
                *sink.lock().expect("the notes are not poisoned") =
                    git.fetch_noticing(location, Some(progress), cancel, Some(&transport.profiles))?;
                Ok(())
            }),
            "Fetch completed".into(),
            Transport::Fetch,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
                if !notes.is_empty() {
                    this.update(cx, |this, cx| this.show_notice(&format!("Fetch completed. {}", notes.join(" ")), cx))
                        .ok();
                }
            }
        })
        .detach();
    }

    /// Pull (inconsistency 19: R32's pull could not be cancelled): one fast-forward pull with Git's progress. Core
    /// keeps it cancellable while the fetch transfers data; once the working tree is updated it runs to completion
    /// and the status row says "Finishing…" without Cancel.
    pub fn pull(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let (Some(_), Some(upstream)) = (&session.status.branch, session.status.upstream.clone()) else { return };
        let remote = self.remote_of(&session, &upstream);
        // What the fetch left out (references whose names are not text) is said beside the result, as Fetch says it.
        let notes: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let sink = notes.clone();
        let task = self.run_transport(
            &session,
            remote,
            "Pulling…".into(),
            format!("Pulling {upstream}"),
            Arc::new(move |git, location, transport, progress, cancel| {
                *sink.lock().expect("the notes are not poisoned") =
                    git.pull_noticing(location, Some(progress), cancel, Some(&transport.profiles))?;
                Ok(())
            }),
            "Pull completed".into(),
            Transport::Pull,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
                if !notes.is_empty() {
                    this.update(cx, |this, cx| this.show_notice(&format!("Pull completed. {}", notes.join(" ")), cx))
                        .ok();
                }
            }
        })
        .detach();
    }

    /// What a push has to say beside its result: large files that went without their content, or that this repository could
    /// not note what the remote has now.
    fn say_push_notes(task: gpui::Task<bool>, notes: PushNotes, done: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if !task.await {
                return;
            }
            let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
            if notes.is_empty() {
                return;
            }
            let text = noted(&done, &notes);
            this.update(cx, |this, cx| this.show_shortened(&text, short_push_notice(&notes), cx)).ok();
        })
        .detach();
    }

    /// Push, or Publish for a branch without an upstream: choose the remote (origin or the first one), push and track
    /// it. Cancellable to the end: once a part was sent the message says that it may have arrived. With no remote it goes to
    /// "Add remote…" instead of pointing to a terminal (inconsistency 21).
    pub fn push(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let Some(branch) = session.status.branch.clone() else { return };
        if let Some(upstream) = session.status.upstream.clone() {
            let remote = self.remote_of(&session, &upstream);
            let pushed = branch.clone();
            let notes: PushNotes = Arc::default();
            let sink = notes.clone();
            let task = self.run_transport(
                &session,
                remote,
                format!("Pushing {branch}…"),
                format!("Pushing {branch}"),
                Arc::new(move |git, location, transport, progress, cancel| {
                    let profiles = Some(&transport.profiles);
                    *sink.lock().expect("the notes are not poisoned") =
                        git.push_noticing(location, &pushed, None, Some(progress), cancel, profiles)?;
                    Ok(())
                }),
                "Push completed".into(),
                Transport::Push,
                cx,
            );
            Self::say_push_notes(task, notes, "Push completed".into(), cx);
            return;
        }
        let common = session.location.common_directory.to_string_lossy().into_owned();
        if let Some(remotes) = self.cache.remotes(&common) {
            self.publish(session, branch, remotes.to_vec(), cx);
            return;
        }
        let (git, location) = parts(&session);
        let read = self.read_async("Reading remotes…", move |_| git.list_remotes(&location), cx);
        cx.spawn(async move |this, cx| {
            let Some(remotes) = read.await else { return };
            this.update(cx, |this, cx| {
                if this.same_checkout(&session, cx) {
                    this.publish(session, branch, remotes, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn publish(&mut self, session: Rc<WorkspaceSession>, branch: String, remotes: Vec<String>, cx: &mut Context<Self>) {
        if remotes.is_empty() {
            if !self.hooks.configure_remote(cx) {
                self.show_notice("Add a remote with Add remote… before publishing this branch.", cx);
            }
            return;
        }
        // The dialog opens with the cached remotes; they are read again behind it.
        let dialog = cx.new(|_| PublishDialog::new(&branch, &remotes));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        self.load_behind(
            &dialog,
            &session,
            "Reading remotes…",
            move |_| async move { cache.read_inventory(&git, &location) },
            |dialog: &mut PublishDialog, inventory, cx| dialog.set_remotes(&inventory.remotes, cx),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                let (remote, listed) = dialog.read_with(cx, |dialog, _| (dialog.selected_remote(), dialog.remotes()));
                let Some(remote) = remote.filter(|remote| listed.contains(remote)) else { return };
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let pushed = branch.clone();
                let target = remote.clone();
                let notes: PushNotes = Arc::default();
                let sink = notes.clone();
                let done = format!("Published {branch} to {remote}");
                let task = this.run_transport(
                    &session,
                    Some(remote.clone()),
                    format!("Publishing {branch} to {remote}…"),
                    format!("Publishing {branch}"),
                    Arc::new(move |git, location, transport, progress, cancel| {
                        let (target, profiles) = (Some(target.as_str()), Some(&transport.profiles));
                        *sink.lock().expect("the notes are not poisoned") =
                            git.push_noticing(location, &pushed, target, Some(progress), cancel, profiles)?;
                        Ok(())
                    }),
                    done.clone(),
                    Transport::Push,
                    cx,
                );
                Self::say_push_notes(task, notes, done, cx);
            })
            .ok();
        })
        .detach();
    }

    /// "Rewrite remote branch…" (R32 `OnRewriteRemote`): the confirmation opens at once on the upstream and prepares
    /// behind it (a read that pins the lease to the last fetched remote tip); confirm by typing the branch name
    /// exactly, then a force-with-lease push of that tip. Nothing fetches in between, so if the remote moved after
    /// the last fetch Git refuses the push ("stale info").
    pub fn rewrite_remote(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let status = &session.status;
        let (Some(branch), Some(head), Some(upstream)) =
            (status.branch.clone(), status.head.clone(), status.upstream.clone())
        else {
            return;
        };
        if !self.gates.can_run(crate::commands::repository_commands::REWRITE_REMOTE, None, cx) {
            return;
        }
        let remote_name = self.remote_of(&session, &upstream).unwrap_or_default();
        let remote_branch = if remote_name.is_empty() {
            upstream.clone()
        } else {
            upstream[(remote_name.len() + 1).min(upstream.len())..].to_string()
        };
        let dialog =
            cx.new(|_| RewriteRemoteDialog::new(&remote_name, &remote_branch, &head, status.ahead, status.behind));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location) = parts(&session);
        let (read_branch, read_head) = (branch.clone(), head.clone());
        self.load_behind(
            &dialog,
            &session,
            "Preparing remote rewrite…",
            move |cancel| async move { git.prepare_remote_rewrite(&location, &read_branch, &read_head, &cancel) },
            |dialog: &mut RewriteRemoteDialog, rewrite: RemoteRewrite, cx| dialog.prepared(rewrite, cx),
            Some(Box::new(|dialog: &mut RewriteRemoteDialog, error, cx| {
                dialog.refuse(OperationError::from_error(&error, None).summary, cx)
            })),
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                let (rewrite, typed, remote_branch) = dialog.read_with(cx, |dialog, _| {
                    (dialog.rewrite().cloned(), dialog.confirmation_text().to_string(), dialog.remote_branch())
                });
                let Some(rewrite) = rewrite else { return };
                if typed != remote_branch {
                    this.show_notice("The remote branch name did not match.", cx);
                    return;
                }
                if !this.can_still_write(&session, cx) {
                    return;
                }
                if this.session(cx).is_none_or(|now| now.status.head.as_deref() != Some(head.as_str())) {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                }
                let subject = format!("Rewriting {}/{remote_branch}", rewrite.remote);
                let (remote, shown_branch) = (rewrite.remote.clone(), remote_branch.clone());
                let notes: PushNotes = Arc::default();
                let sink = notes.clone();
                let task = this.run_transport(
                    &session,
                    Some(rewrite.remote.clone()),
                    format!("{subject}…"),
                    subject,
                    Arc::new(move |git, location, transport, progress, cancel| {
                        let profile = transport.single.as_ref();
                        match git.rewrite_remote_noticing(location, &rewrite, Some(progress), cancel, profile) {
                            Err(error) if SyncTransport::is_stale_lease(&error) => Err(anyhow!(
                                "{remote}/{shown_branch} moved after your last fetch, so it was not replaced. Fetch, review the new commits and try again.\n\n{error}"
                            )),
                            other => {
                                *sink.lock().expect("the notes are not poisoned") = other?;
                                Ok(())
                            }
                        }
                    }),
                    "Remote branch rewritten".into(),
                    Transport::Push,
                    cx,
                );
                Self::say_push_notes(task, notes, "Remote branch rewritten".into(), cx);
            })
            .ok();
        })
        .detach();
    }
}

/// What a row without room says in place of the notes of a push, what the person has to act on first. (The engine's words;
/// `native_lfs_upload.rs` and `native_push_notes.rs` read real ones.)
fn short_push_notice(notes: &[String]) -> Option<SharedString> {
    let says = |words: &str| notes.iter().any(|note| note.contains(words));
    if says("Pushed without the content of ") {
        Some("Some LFS files not sent".into())
    } else if says("its upstream was not saved") {
        Some("Pushed, upstream not saved".into())
    } else {
        says("could not note it for ").then(|| "Pushed, fetch to show it".into())
    }
}

#[cfg(test)]
mod tests {
    use super::short_push_notice;

    #[test]
    fn a_row_without_room_says_what_a_push_left_open() {
        let short = |notes: &[&str]| {
            short_push_notice(&notes.iter().map(|note| note.to_string()).collect::<Vec<_>>())
                .map(|text| text.to_string())
        };
        let files = "Pushed without the content of 1 file (Git LFS): a.bin. It is neither here nor on the server";
        let noted = "The push arrived, but this repository could not note it for origin/main (refs/remotes/origin/main.lock \
                     exists). Fetch when that is over; until then the commits are shown as not pushed";
        let upstream = "main was pushed, but its upstream was not saved: another program is using this repository \
                        (config.lock exists). Publish it again to save it";
        assert_eq!(short(&[]), None);
        assert_eq!(short(&[noted]).as_deref(), Some("Pushed, fetch to show it"));
        assert_eq!(short(&[noted, upstream]).as_deref(), Some("Pushed, upstream not saved"));
        assert_eq!(short(&[files, noted]).as_deref(), Some("Some LFS files not sent"));
    }
}
