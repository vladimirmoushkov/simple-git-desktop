//! Port of `Header/HeaderActions.Registry.cs`: the repository registry: add existing, clone, initialize, remove from
//! the list (PARITY §1).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::anyhow;
use gpui::{AppContext as _, Context, SharedString};
use sgd_core::{Cancel, GitAuthenticationKind};

use super::header_actions::{BLOCKED_BY_WRITE, HeaderActions, SpeedUpAfterOpen};
use super::header_dialogs::{CloneDialog, FolderPathDialog};
use super::repository_registry::RepositoryRegistry;
use crate::dialogs::DialogModel;
use crate::operations::{GitOperationProgress, OperationError, OperationOptions, OperationTracker};
use crate::selectors::RepositoryItem;
use crate::settings::{
    GitAuthentication, PathKeys, RecentRepository, RemoteAuthenticationStore, RepositoryPreferences,
};

impl HeaderActions {
    /// "Add existing…": a folder picker starting in the open checkout (R32 "Open"). It has no confirmation step, so a
    /// repository new to the list gets Git's speed-ups silently (when the remembered answer is yes), with Undo in the
    /// notice.
    pub fn add_existing(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let start = self.session(cx).map(|session| session.checkout_path());
        let picked = self.files.pick_folder("Open a repository or worktree", start.as_deref(), cx);
        self.with_folder(picked, ("Add existing repository", "Add"), Self::open_added, cx);
    }

    /// "Initialize…": a folder; one that already has `.git` is just opened (R32). Speed-ups as Add existing.
    pub fn initialize(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let picked = self.files.pick_folder("Choose a folder for the Git repository", None, cx);
        self.with_folder(picked, ("Initialize a repository", "Initialize"), Self::initialize_folder, cx);
    }

    /// Runs `then` with the folder the person picks, or types where the system cannot show a folder dialog.
    fn with_folder(
        &mut self,
        picked: gpui::Task<anyhow::Result<Option<String>>>,
        (title, primary): (&'static str, &'static str),
        then: fn(&mut Self, String, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let folder = match picked.await {
                Ok(folder) => folder,
                Err(error) => {
                    log::warn!("the folder picker failed: {error:#}");
                    let Ok((dialog, shown)) = this.update(cx, |this, cx| {
                        let dialog = cx.new(|_| FolderPathDialog::new(title, primary));
                        let shown = this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
                        (dialog, shown)
                    }) else {
                        return;
                    };
                    if !shown.await {
                        return;
                    }
                    Some(dialog.read_with(cx, |dialog, _| dialog.path_text()))
                }
            };
            if let Some(folder) = folder {
                this.update(cx, |this, cx| then(this, folder, cx)).ok();
            }
        })
        .detach();
    }

    fn open_added(&mut self, folder: String, cx: &mut Context<Self>) {
        self.open_after_add(&folder, None, SpeedUpAfterOpen::Silent, cx);
    }

    fn initialize_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        let path = std::path::absolute(&folder).unwrap_or_else(|_| PathBuf::from(&folder));
        let probe = path.join(".git");
        let existing = cx.background_spawn(crate::threading::caught(async move { probe.exists() }));
        cx.spawn(async move |this, cx| {
            let existing = match existing.await {
                Ok(existing) => existing,
                Err(error) => {
                    let shown = error.operation_error(Some("Opening the folder"));
                    this.update(cx, |this, cx| {
                        this.operations.update(cx, |tracker, cx| tracker.report_error(shown, cx));
                    })
                    .ok();
                    return;
                }
            };
            let path_text = path.to_string_lossy().into_owned();
            if existing {
                this.update(cx, |this, cx| this.open_after_add(&path_text, None, SpeedUpAfterOpen::Silent, cx)).ok();
                return;
            }
            let Ok(git) = this.update(cx, |this, cx| this.workspace.read(cx).git()) else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.is_writing(cx) {
                    this.show_notice(BLOCKED_BY_WRITE, cx);
                    return;
                }
                let work_path = path.clone();
                let run = OperationTracker::run(
                    &this.operations,
                    "Initializing repository…",
                    OperationOptions::WRITE,
                    None,
                    cx,
                    |_| async move { git.initialize(&work_path).map(|_| ()) },
                );
                cx.spawn(async move |this, cx| {
                    if run.await.is_some() {
                        this.update(cx, |this, cx| {
                            this.open_after_add(
                                &path_text,
                                Some("Repository initialized".into()),
                                SpeedUpAfterOpen::Silent,
                                cx,
                            )
                        })
                        .ok();
                    }
                })
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Clone…": the dialog runs the clone with progress and Cancel, then the clone opens (R32 §1). Its "Speed up Git
    /// for this repository" box starts with the remembered answer; a finished clone remembers the new one.
    pub fn clone_repository(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let recent = self
            .settings
            .read(cx)
            .current()
            .recent
            .first()
            .map(|entry| entry.main_path.clone())
            .or_else(|| self.session(cx).map(|session| session.main_path.clone()));
        // The folder of the last repository suggests where the clone goes. The dialog opens at once; whether that
        // folder still exists is checked behind it (a slow or missing drive never holds it back).
        let parent = recent.and_then(|recent| {
            Path::new(recent.trim_end_matches(['/', '\\'])).parent().map(|parent| parent.to_string_lossy().into_owned())
        });
        let speed_up = self.settings.read(cx).current().speed_up_git.unwrap_or(true);
        let built_in = self.workspace.read(cx).git().is_native();
        let authentication = self.hooks.clone_authentication(cx);
        let os = self.os;
        let actions = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let mut dialog = CloneDialog::new(parent.clone(), authentication, speed_up, os, cx);
            if built_in {
                dialog.hide_speed_up();
            }
            dialog.run = Some(Rc::new(move |dialog, cancel, cx| Self::run_clone(actions.clone(), dialog, cancel, cx)));
            dialog
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        if let Some(parent) = parent {
            dialog.update(cx, |dialog, cx| {
                drop(dialog.load_behind(
                    "Checking the suggested folder…",
                    |_| async move { Ok(Path::new(&parent).is_dir()) },
                    |dialog, exists: bool, _| {
                        if !exists {
                            dialog.forget_default_parent();
                        }
                    },
                    |_, _, _| {},
                    cx,
                ));
            });
        }
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let (cloned, notice, checked, offered) = dialog.read_with(cx, |dialog, _| {
                let (cloned, notice) = (dialog.cloned_path.clone(), dialog.cloned_notice.clone());
                (cloned, notice, dialog.speed_up_checked(), dialog.speed_up_offered())
            });
            let Some(cloned) = cloned else { return };
            this.update(cx, |this, cx| {
                // Not offered (the built-in engine): the remembered answer stays as it is.
                if offered {
                    this.settings
                        .update(cx, |store, cx| store.update_in(cx, |settings| settings.speed_up_git = Some(checked)));
                }
                this.open_after_add(
                    &cloned,
                    notice,
                    if checked { SpeedUpAfterOpen::Chosen } else { SpeedUpAfterOpen::None },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    /// The clone itself, inside the dialog (C#: `RunCloneAsync`): `Ok(true)` closes the dialog, an error shows in it.
    fn run_clone(
        actions: gpui::WeakEntity<HeaderActions>,
        dialog: &CloneDialog,
        cancel: Cancel,
        cx: &mut Context<CloneDialog>,
    ) -> gpui::Task<anyhow::Result<bool>> {
        let url = dialog.url_text();
        let destination =
            std::path::absolute(dialog.destination_text()).unwrap_or_else(|_| PathBuf::from(dialog.destination_text()));
        let authentication = dialog.authentication(cx);
        let work = cx.spawn(async move |dialog, cx| {
            let Ok(prepared) = actions.update(cx, |actions, cx| {
                if actions.is_writing(cx) {
                    return Err(anyhow!(BLOCKED_BY_WRITE));
                }
                let git = actions.workspace.read(cx).git();
                let clock = actions.clock(cx);
                let flow = actions.sign_in_flow(&git);
                Ok((git, actions.operations.clone(), actions.settings.clone(), actions.hooks.clone(), clock, flow))
            }) else {
                return Ok(false);
            };
            let (git, operations, settings, hooks, clock, flow) = prepared?;
            let name = destination.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let text = format!("Cloning {name}…");
            let started = operations.update(cx, |tracker, cx| {
                tracker.start_linked(text.clone(), OperationOptions::TRANSFER, Some(&cancel), cx)
            })?;
            let id = started.id();
            // (from here on the operation is ended on every way out, whether the dialog is still there or not)
            dialog
                .update(cx, |dialog, cx| {
                    dialog.show_progress(text.clone());
                    cx.notify();
                })
                .ok();
            // The dialog shows Git's phase ("Cloning orchard · Receiving objects 45%") or the elapsed time before Git
            // reports.
            let phase: Arc<Mutex<Option<String>>> = Arc::default();
            let running = Arc::new(AtomicBool::new(true));
            let ticker = {
                let (phase, running, text) = (phase.clone(), running.clone(), text.clone());
                let started_at = std::time::Instant::now();
                cx.spawn({
                    let dialog = dialog.clone();
                    async move |cx| {
                        while running.load(Ordering::SeqCst) {
                            cx.background_executor().timer(Duration::from_millis(250)).await;
                            if !running.load(Ordering::SeqCst) {
                                break;
                            }
                            let shown = phase
                                .lock()
                                .expect("the phase is not poisoned")
                                .clone()
                                .unwrap_or_else(|| format!("{text} {:.0} s", started_at.elapsed().as_secs_f64()));
                            if dialog
                                .update(cx, |dialog, cx| {
                                    if !dialog.dialog().is_closed() {
                                        dialog.show_progress(shown);
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                })
            };
            let may_prompt = hooks.may_prompt(authentication.as_ref(), Some(&url));
            let operation_cancel = started.cancel().clone();
            // A question of the network engine (an unknown server, a passphrase, a sign-in, the Windows account, an
            // untrusted certificate) opens its dialog over the Clone dialog and the clone runs again with the answer.
            // Cancel in that dialog ends the clone as cancelled.
            let still_valid = {
                let dialog = dialog.clone();
                move |cx: &mut gpui::AsyncApp| {
                    dialog.update(cx, |dialog, _| !dialog.dialog().is_closed()).unwrap_or(false)
                }
            };
            let work = flow.run(&operation_cancel, &still_valid, cx, async |cx| {
                let (git, url, destination, authentication, phase, started, clock, operation_cancel) = (
                    git.clone(),
                    url.clone(),
                    destination.clone(),
                    authentication.clone(),
                    phase.clone(),
                    started.clone(),
                    clock.clone(),
                    operation_cancel.clone(),
                );
                let asked = operation_cancel.clone();
                let cloned = cx
                    .background_executor()
                    .spawn(crate::threading::guarded(async move {
                        let mirror: crate::settings::Mirror = Arc::new(move |shown: &str| {
                            *phase.lock().expect("the phase is not poisoned") = Some(shown.to_string())
                        });
                        let progress = GitOperationProgress::new(
                            &*clock,
                            started,
                            &text_of(&destination),
                            true,
                            may_prompt,
                            Some(mirror),
                        );
                        let (location, notes) = git.clone_repository_noticing(
                            &url,
                            &destination,
                            Some(&|value| progress.report(value)),
                            &operation_cancel,
                            authentication.as_ref(),
                        )?;
                        // R32: a chosen authentication is saved for origin (or the first remote).
                        let remote = match &authentication {
                            Some(authentication) if authentication.kind != GitAuthenticationKind::GitDefaults => {
                                let remotes = git.list_remotes(&location).unwrap_or_default();
                                let remote = if remotes.iter().any(|remote| remote == "origin") {
                                    Some("origin".to_string())
                                } else {
                                    remotes.first().cloned()
                                };
                                remote.map(|remote| {
                                    (
                                        location.common_directory.to_string_lossy().into_owned(),
                                        remote,
                                        authentication.clone(),
                                    )
                                })
                            }
                            _ => None,
                        };
                        anyhow::Ok((remote, notes))
                    }))
                    .await;
                match cloned {
                    // A question for a person who has closed the dialog is not asked: the clone ends as cancelled.
                    Err(error) if !still_valid(cx) && flow.would_ask(&error) => {
                        asked.cancel();
                        Err(anyhow::Error::new(sgd_core::Cancelled))
                    }
                    cloned => cloned,
                }
            });
            let result = work.await;
            running.store(false, Ordering::SeqCst);
            drop(ticker);
            match result {
                Ok((save, notes)) => {
                    if let Some((common, remote, authentication)) = save {
                        cx.update(|cx| {
                            RemoteAuthenticationStore::save(
                                &settings,
                                &common,
                                &remote,
                                Some(&GitAuthentication::from_core(&authentication)),
                                cx,
                            )
                        });
                    }
                    // A sign-in that could not be saved, and files the checkout left as they are stored (Git LFS, filters,
                    // encodings), are said beside the result, never as a failure.
                    let mut said: Vec<String> = flow.take_warnings().into_iter().take(1).collect();
                    said.extend(notes);
                    let with_what_is_said = |done: String| match said.is_empty() {
                        true => done,
                        false => format!("{}. {}", done.trim_end_matches('.'), said.join(" ")),
                    };
                    let opened = with_what_is_said("Repository cloned".to_string());
                    // Handed to the dialog to open; one that is gone has no one who wants it opened.
                    let kept = dialog
                        .update(cx, |dialog, _| {
                            let open = !dialog.dialog().is_closed();
                            if open {
                                dialog.cloned_path = Some(destination.to_string_lossy().into_owned());
                                dialog.cloned_notice = Some(opened.clone());
                            }
                            open
                        })
                        .unwrap_or(false);
                    let done = if kept {
                        opened
                    } else {
                        with_what_is_said(format!("Repository cloned to {}. It was not opened.", destination.display()))
                    };
                    operations.update(cx, |tracker, cx| tracker.complete(id, Some(done.into()), Vec::new(), cx));
                    Ok(kept)
                }
                Err(error) if sgd_core::is_cancelled(&error) && started.is_cancelled() => {
                    // Core owns the private transfer folder. The chosen destination may hold another client's files.
                    operations.update(cx, |tracker, cx| tracker.cancelled(id, cx));
                    dialog
                        .update(cx, |dialog, cx| {
                            if !dialog.dialog().is_closed() {
                                dialog.dialog_mut().error = Some("Clone cancelled.".into());
                                cx.notify();
                            }
                        })
                        .ok();
                    Ok(false)
                }
                Err(error) => {
                    operations.update(cx, |tracker, cx| tracker.fail_with(id, &error, cx));
                    // a sign-in the person asked to save that was not saved is told beside the failure
                    let summary = OperationError::from_error(&error, None).summary;
                    match flow.take_warnings().into_iter().next() {
                        Some(warning) => Err(anyhow!(format!("{summary} {warning}"))),
                        None => Err(anyhow!(summary)),
                    }
                }
            }
        });
        // The dialog only waits for the result. The work itself is not its own: closing the dialog cancels the clone,
        // and the work still says how it ended.
        let (said, heard) = futures::channel::oneshot::channel();
        cx.spawn(async move |_, _| {
            let _ = said.send(work.await);
        })
        .detach();
        cx.spawn(async move |_, _| heard.await.unwrap_or(Ok(false)))
    }

    /// "Remove from list": confirms naming the repository, closes it if it is open (back to Welcome), and forgets its
    /// registry entries, saved identity and saved authentication; the composer drops its draft through the title
    /// bar's `RepositoryRemoved` event (inconsistency 10). Disabled while writing (inconsistency 9).
    pub fn remove_repository(&mut self, item: Option<Arc<RepositoryItem>>, cx: &mut Context<Self>) {
        let session = self.session(cx);
        let entry = match (&item, &session) {
            (Some(item), _) => Some(item.entry.clone()),
            (None, Some(session)) => {
                let common = session.location.common_directory.to_string_lossy().into_owned();
                Some(
                    self.settings
                        .read(cx)
                        .current()
                        .recent
                        .iter()
                        .find(|recent| PathKeys::same(Some(&recent.common_directory), Some(&common)))
                        .cloned()
                        .unwrap_or_else(|| {
                            RecentRepository::new(common, session.main_path.clone(), session.checkout_path(), None)
                        }),
                )
            }
            (None, None) => None,
        };
        let Some(entry) = entry else { return };
        self.close_flyouts(cx);
        let caption = entry.caption();
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Remove {caption} from the list?"),
                "The files stay on disk. The repository's saved commit identity, remote authentication and unsent commit message are forgotten.",
                Some(SharedString::from(entry.main_path.clone())),
                "Remove from list",
                true,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |this, cx| {
                if this.is_writing(cx) {
                    this.show_notice(BLOCKED_BY_WRITE, cx);
                    return;
                }
                let common = entry.common_directory.clone();
                let matches = |session: &crate::workflow::WorkspaceSession| {
                    PathKeys::same(Some(&session.location.common_directory.to_string_lossy()), Some(&common))
                };
                let open_now = this.session(cx).is_some_and(|open| matches(&open));
                let opening =
                    this.workspace.read(cx).is_opening() && session.as_ref().is_some_and(|before| matches(before));
                if open_now || opening {
                    this.workspace.update(cx, |workspace, cx| workspace.close(cx));
                }
                this.settings.update(cx, |store, cx| {
                    store.update_in(cx, |settings| {
                        RepositoryRegistry::remove_entry(settings, &common);
                        RepositoryPreferences::forget_in(settings, &common);
                    })
                });
                this.hooks.forget_repository(&common, cx);
                this.title
                    .update(cx, |title, cx| {
                        title.repository_removed(&common, cx);
                        title.load_repositories(cx);
                    })
                    .ok();
                this.show_notice(&format!("Removed {caption} from the list"), cx);
            })
            .ok();
        })
        .detach();
    }
}

fn text_of(path: &Path) -> String {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    format!("Cloning {name}")
}
