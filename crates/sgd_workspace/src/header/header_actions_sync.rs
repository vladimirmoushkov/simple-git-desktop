//! Port of `Header/HeaderActions.Sync.cs`: sync: fetch, pull, push / publish, rewrite remote branch (PARITY §4), and
//! `SyncTransport` (what a transport runs with).

use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use gpui::{AppContext as _, Context, SharedString};
use sgd_core::{
    AuthenticationProfiles, Cancel, Git, GitAuthentication, Progress, PushQuestion, PushTarget, RemoteRewrite,
    RepositoryLocation,
};

use super::header_actions::{CHECKOUT_CHANGED, HeaderActions, parts};
use super::header_actions_branches::noted;
use super::header_dialogs::{PublishDialog, RewriteRemoteDialog};
use super::sync_rules::{longest_remote, n0};
use crate::dialogs::{ConfirmationDialog, DialogModel};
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

/// A `PushTarget` that owns what it names.
#[derive(Debug, Clone)]
enum To {
    /// To the upstream the branch has.
    Usual,
    Shown {
        remote: String,
        reference: String,
    },
    Named {
        remote: String,
        follow: bool,
    },
}

impl To {
    fn target(&self) -> PushTarget<'_> {
        match self {
            To::Usual => PushTarget::Usual { first_remote: None },
            To::Shown { remote, reference } => PushTarget::Shown { remote, reference },
            To::Named { remote, follow } => PushTarget::Named { remote, follow: *follow },
        }
    }

    fn remote(&self) -> &str {
        match self {
            To::Usual => "",
            To::Shown { remote, .. } | To::Named { remote, .. } => remote,
        }
    }

    /// What the status row says while it runs and after it.
    fn said(&self, branch: &str) -> (String, String) {
        match self {
            To::Named { remote, follow: true } => {
                (format!("Publishing {branch} to {remote}…"), format!("Published {branch} to {remote}"))
            }
            To::Named { remote, follow: false } => {
                (format!("Pushing {branch} to {remote}…"), format!("Pushed {branch} to {remote}/{branch}"))
            }
            To::Usual | To::Shown { .. } => (format!("Pushing {branch}…"), "Push completed".into()),
        }
    }
}

/// The upstream of a question as a person reads it: `origin/main`, or the full reference where it is no branch.
fn short(question: &PushQuestion) -> String {
    let branch = question.reference.strip_prefix("refs/heads/");
    match (question.remote.as_str(), branch) {
        (".", Some(branch)) => branch.to_string(),
        (".", None) => question.reference.clone(),
        (remote, Some(branch)) => format!("{remote}/{branch}"),
        (remote, None) => format!("{} on {remote}", question.reference),
    }
}

const QUESTION_WIDTH: f32 = 560.0;

/// How many characters the two buttons beside Cancel hold in a dialog of `QUESTION_WIDTH`. Longer names are left to the
/// message, which wraps.
const BUTTON_CHARACTERS: usize = 44;

/// The words of the question and what its two buttons do.
struct PushAsked {
    title: String,
    message: String,
    primary: (String, To),
    secondary: Option<(String, To)>,
}

impl PushAsked {
    /// The question, with buttons that fit it.
    fn of(branch: &str, question: &PushQuestion, offered: Option<&str>, ahead: u32) -> Option<PushAsked> {
        let mut asked = PushAsked::named(branch, question, offered, ahead)?;
        let buttons = [Some(&asked.primary), asked.secondary.as_ref()];
        if buttons.iter().flatten().map(|(text, _)| text.chars().count()).sum::<usize>() > BUTTON_CHARACTERS {
            for (text, to) in [Some(&mut asked.primary), asked.secondary.as_mut()].into_iter().flatten() {
                match to {
                    To::Named { remote, follow: true } => {
                        asked.message.push_str(&format!(" Publishing makes {remote}/{branch} and follows it."));
                        *text = "Publish under its own name".to_string();
                    }
                    To::Named { remote, follow: false } => *text = format!("Push to {remote}"),
                    To::Usual | To::Shown { .. } => *text = "Push to the upstream".to_string(),
                }
            }
        }
        Some(asked)
    }

    /// `offered`: the remote that publishing offers. `None` where there is nowhere to push.
    fn named(branch: &str, question: &PushQuestion, offered: Option<&str>, ahead: u32) -> Option<PushAsked> {
        let upstream = short(question);
        let there = &question.remote;
        let on_a_branch = question.reference.starts_with("refs/heads/");
        let own = |remote: &str, follow: bool| {
            let text = match follow {
                true => format!("Publish as {remote}/{branch}"),
                false => format!("Push to {remote}/{branch}"),
            };
            (text, To::Named { remote: remote.to_string(), follow })
        };
        let shown =
            (format!("Push to {upstream}"), To::Shown { remote: there.clone(), reference: question.reference.clone() });
        if there == "." {
            let offered = offered?;
            return Some(PushAsked {
                title: format!("Publish \"{branch}\" to {offered}?"),
                message: format!("This branch follows {upstream} in this repository, not a server."),
                primary: own(offered, true),
                secondary: None,
            });
        }
        let title = format!("Push \"{branch}\" to {upstream}?");
        if let Some((settings, configured)) = &question.settings_remote {
            let message = match configured {
                true => format!("Your Git settings send pushes to {settings}, but this branch follows {upstream}."),
                false => format!("Your Git settings send pushes to another place, but this branch follows {upstream}."),
            };
            let fork = configured.then(|| own(settings, false));
            // (a reference that is no branch cannot be pushed to)
            return match (on_a_branch, fork) {
                (true, secondary) => Some(PushAsked { title, message, primary: shown, secondary }),
                (false, fork) => {
                    let primary = fork.unwrap_or_else(|| own(there, true));
                    Some(PushAsked { title, message, primary, secondary: None })
                }
            };
        }
        if !on_a_branch {
            return Some(PushAsked {
                title: format!("Publish \"{branch}\" to {there}?"),
                message: format!("This branch follows {} on {there}, which is not a branch.", question.reference),
                primary: own(there, true),
                secondary: None,
            });
        }
        let commits = match ahead {
            0 => String::new(),
            1 => format!(" Your commit goes to {upstream}."),
            count => format!(" Your {} commits go to {upstream}.", n0(count)),
        };
        Some(PushAsked {
            title,
            message: format!("This branch follows {upstream}, which has another name.{commits}"),
            primary: shown,
            secondary: Some(own(there, true)),
        })
    }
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
    /// it. A branch whose upstream has another name, or whose push settings name another remote, is asked about first.
    /// Cancellable to the end: once a part was sent the message says that it may have arrived. With no remote it goes to
    /// "Add remote…" instead of pointing to a terminal (inconsistency 21).
    pub fn push(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let Some(branch) = session.status.branch.clone() else { return };
        // A branch that follows nothing is published; the dialog opens in the same frame.
        if session.status.upstream.is_none() {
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
            return;
        }
        let (git, location) = parts(&session);
        let asked = branch.clone();
        let read = self.read_async(
            "Reading where to push…",
            move |_| Ok((git.push_plan(&location, &asked)?, git.list_remotes(&location)?)),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Some((plan, remotes)) = read.await else { return };
            this.update(cx, |this, cx| {
                if !this.same_checkout(&session, cx) {
                    return;
                }
                if this.session(cx).is_none_or(|now| now.status.branch.as_deref() != Some(branch.as_str())) {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                }
                match plan.ask {
                    Some(question) => this.ask_push(session, branch, question, plan.preferred_remote, remotes, cx),
                    None => this.push_upstream(session, branch, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn push_upstream(&mut self, session: Rc<WorkspaceSession>, branch: String, cx: &mut Context<Self>) {
        let remote = session.status.upstream.as_deref().and_then(|upstream| self.remote_of(&session, upstream));
        let text = format!("Pushing {branch}…");
        self.send(&session, branch, remote, To::Usual, text, "Push completed".into(), cx);
    }

    /// The push of a branch as chosen, with what it has to say after `done`.
    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        session: &WorkspaceSession,
        branch: String,
        remote: Option<String>,
        to: To,
        text: String,
        done: String,
        cx: &mut Context<Self>,
    ) {
        let subject = text.trim_end_matches('…').to_string();
        let notes: PushNotes = Arc::default();
        let sink = notes.clone();
        let task = self.run_transport(
            session,
            remote,
            text,
            subject,
            Arc::new(move |git, location, transport, progress, cancel| {
                let profiles = Some(&transport.profiles);
                *sink.lock().expect("the notes are not poisoned") =
                    git.push_to_noticing(location, &branch, to.target(), Some(progress), cancel, profiles)?;
                Ok(())
            }),
            done.clone(),
            Transport::Push,
            cx,
        );
        Self::say_push_notes(task, notes, done, cx);
    }

    /// The question before a push that the branch's name would not let a person expect (see `Git::push_plan`).
    fn ask_push(
        &mut self,
        session: Rc<WorkspaceSession>,
        branch: String,
        question: PushQuestion,
        preferred: Option<String>,
        remotes: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        // (the remote that publishing offers, for a branch that follows one in this repository)
        let offered = preferred
            .or_else(|| remotes.iter().find(|name| *name == "origin").cloned())
            .or_else(|| remotes.first().cloned());
        let Some(asked) = PushAsked::of(&branch, &question, offered.as_deref(), session.status.ahead) else {
            // (no remote is left: as publishing does, offer to add one)
            self.publish(session, branch, remotes, cx);
            return;
        };
        let PushAsked { title, message, primary, secondary } = asked;
        let dialog = cx.new(|_| {
            let mut dialog = ConfirmationDialog::new(title, message, None, primary.0, false);
            let state = DialogModel::dialog_mut(&mut dialog);
            state.width = QUESTION_WIDTH;
            state.secondary_text = secondary.as_ref().map(|(text, _)| text.clone().into());
            state.initial_focus_cancel = true;
            dialog
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                let chose_secondary = dialog.read(cx).dialog().chose_secondary();
                let choice = match secondary {
                    Some((_, choice)) if chose_secondary => choice,
                    _ => primary.1,
                };
                if !this.can_still_write(&session, cx) {
                    return;
                }
                if this.session(cx).is_none_or(|now| now.status.branch.as_deref() != Some(branch.as_str())) {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                }
                let (text, done) = choice.said(&branch);
                this.send(&session, branch, Some(choice.remote().to_string()), choice, text, done, cx);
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
        // The dialog opens with the cached remotes; they are read again behind it, with the one that the push settings
        // name, which is then the one offered.
        let dialog = cx.new(|_| PublishDialog::new(&branch, &remotes));
        let offered = dialog.read(cx).selected_remote();
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        let asked = branch.clone();
        self.load_behind(
            &dialog,
            &session,
            "Reading remotes…",
            move |_| async move {
                let preferred = git.push_plan(&location, &asked).ok().and_then(|plan| plan.preferred_remote);
                Ok((cache.read_inventory(&git, &location)?, preferred))
            },
            move |dialog: &mut PublishDialog, (inventory, preferred), cx| {
                // (not over a choice the person has made meanwhile)
                let untouched = dialog.selected_remote() == offered;
                dialog.set_remotes(&inventory.remotes, cx);
                if let Some(preferred) = preferred.filter(|_| untouched) {
                    dialog.prefer(&preferred);
                }
            },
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
                let text = format!("Publishing {branch} to {remote}…");
                let done = format!("Published {branch} to {remote}");
                this.send(&session, branch, Some(remote.clone()), To::Named { remote, follow: true }, text, done, cx);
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
