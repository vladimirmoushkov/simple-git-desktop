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
use super::header_dialogs::CloneDialog;
use super::repository_registry::RepositoryRegistry;
use crate::dialogs::DialogModel;
use crate::operations::{GitOperationProgress, OperationError, OperationOptions, OperationTracker};
use crate::selectors::RepositoryItem;
use crate::settings::{GitAuthentication, PathKeys, RecentRepository, SavedRemoteAuthentication};

/// "Git was not found" (C#: `GitRequirement.NotFound`).
pub const GIT_NOT_FOUND: &str = "Git was not found. Install Git 2.36 or later.";

impl HeaderActions {
    /// "Add existing…": a folder picker starting in the open checkout (R32 "Open"). It has no confirmation step, so a
    /// repository new to the list gets Git's speed-ups silently (when the remembered answer is yes), with Undo in the
    /// notice.
    pub fn add_existing(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let start = self.session(cx).map(|session| session.checkout_path());
        let picked = self.files.pick_folder("Open a repository or worktree", start.as_deref(), cx);
        cx.spawn(async move |this, cx| {
            let folder = match picked.await {
                Ok(folder) => folder,
                Err(error) => {
                    log::warn!("the folder picker failed: {error:#}");
                    None
                }
            };
            if let Some(folder) = folder {
                this.update(cx, |this, cx| this.open_after_add(&folder, None, SpeedUpAfterOpen::Silent, cx)).ok();
            }
        })
        .detach();
    }

    /// "Initialize…": a folder; one that already has `.git` is just opened (R32). Speed-ups as Add existing.
    pub fn initialize(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let picked = self.files.pick_folder("Choose a folder for the Git repository", None, cx);
        cx.spawn(async move |this, cx| {
            let folder = match picked.await {
                Ok(Some(folder)) => folder,
                Ok(None) => return,
                Err(error) => {
                    log::warn!("the folder picker failed: {error:#}");
                    return;
                }
            };
            let path = std::path::absolute(&folder).unwrap_or_else(|_| PathBuf::from(&folder));
            let probe = path.join(".git");
            let existing = cx.background_spawn(async move { probe.exists() }).await;
            let path_text = path.to_string_lossy().into_owned();
            if existing {
                this.update(cx, |this, cx| this.open_after_add(&path_text, None, SpeedUpAfterOpen::Silent, cx)).ok();
                return;
            }
            let Ok(git) = this.update(cx, |this, cx| this.workspace.update(cx, |workspace, cx| workspace.git(cx)))
            else {
                return;
            };
            let git = git.await;
            this.update(cx, |this, cx| {
                let Some(git) = git else {
                    this.operations.update(cx, |tracker, cx| {
                        tracker.report_error(OperationError::from_text(GIT_NOT_FOUND, None), cx)
                    });
                    return;
                };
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
        let choice = self.hooks.authentication_choice(cx);
        let os = self.os;
        let actions = cx.weak_entity();
        let dialog = cx.new(|_| {
            let mut dialog = CloneDialog::new(parent.clone(), choice, speed_up, os);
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
            let (cloned, checked) =
                dialog.read_with(cx, |dialog, _| (dialog.cloned_path.clone(), dialog.speed_up_checked()));
            let Some(cloned) = cloned else { return };
            this.update(cx, |this, cx| {
                this.settings
                    .update(cx, |store, cx| store.update_in(cx, |settings| settings.speed_up_git = Some(checked)));
                this.open_after_add(
                    &cloned,
                    Some("Repository cloned".into()),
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
        let authentication = dialog.authentication();
        cx.spawn(async move |dialog, cx| {
            let Ok(prepared) = actions.update(cx, |actions, cx| {
                if actions.is_writing(cx) {
                    return Err(anyhow!(BLOCKED_BY_WRITE));
                }
                let git = actions.workspace.update(cx, |workspace, cx| workspace.git(cx));
                Ok((git, actions.operations.clone(), actions.settings.clone(), actions.hooks.clone()))
            }) else {
                return Ok(false);
            };
            let (git, operations, settings, hooks) = prepared?;
            let Some(git) = git.await else { return Err(anyhow!(GIT_NOT_FOUND)) };
            let existed_before = {
                let destination = destination.clone();
                cx.background_spawn(async move { destination.is_dir() }).await
            };
            let name = destination.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let text = format!("Cloning {name}…");
            let started = operations.update(cx, |tracker, cx| {
                tracker.start_linked(text.clone(), OperationOptions::WRITE, Some(&cancel), cx)
            })?;
            let id = started.id();
            dialog.update(cx, |dialog, cx| {
                dialog.show_progress(text.clone());
                cx.notify();
            })?;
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
            let work = {
                let (url, destination, authentication, phase, started) =
                    (url.clone(), destination.clone(), authentication.clone(), phase.clone(), started.clone());
                cx.background_spawn(async move {
                    let mirror: crate::operations::Mirror = Arc::new(move |shown: &str| {
                        *phase.lock().expect("the phase is not poisoned") = Some(shown.to_string())
                    });
                    let progress =
                        GitOperationProgress::new(started, &text_of(&destination), true, may_prompt, Some(mirror));
                    let location = git.clone_repository_with_progress(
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
                    anyhow::Ok(remote)
                })
            };
            let result = work.await;
            running.store(false, Ordering::SeqCst);
            drop(ticker);
            match result {
                Ok(save) => {
                    if let Some((common, remote, authentication)) = save {
                        settings.update(cx, |store, cx| {
                            store.update_in(cx, |settings| {
                                save_authentication(settings, &common, &remote, &authentication)
                            })
                        });
                    }
                    operations.update(cx, |tracker, cx| {
                        tracker.complete(id, Some("Repository cloned".into()), Vec::new(), cx)
                    });
                    dialog.update(cx, |dialog, _| {
                        dialog.cloned_path = Some(destination.to_string_lossy().into_owned())
                    })?;
                    Ok(true)
                }
                Err(error) if sgd_core::is_cancelled(&error) && started.is_cancelled() => {
                    started.report(Some("Removing the partly cloned folder…"), None);
                    let removed = destination.clone();
                    cx.background_spawn(async move { remove_partial_clone(&removed, existed_before) }).await;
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
                    Err(anyhow!(OperationError::from_error(&error, None).summary))
                }
            }
        })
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
                        settings
                            .remote_authentications
                            .retain(|saved| !PathKeys::same(Some(&saved.common_directory), Some(&common)));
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

/// Stores a mode (for example after a clone). C#: `RemoteAuthenticationStore.Set`.
pub fn save_authentication(
    settings: &mut crate::settings::AppSettings,
    common_directory: &str,
    remote: &str,
    authentication: &sgd_core::GitAuthentication,
) {
    settings.remote_authentications.retain(|item| {
        !(PathKeys::same(Some(&item.common_directory), Some(common_directory)) && item.remote == remote)
    });
    if authentication.kind != GitAuthenticationKind::GitDefaults {
        settings.remote_authentications.push(SavedRemoteAuthentication {
            common_directory: PathKeys::normalize(common_directory),
            remote: remote.to_string(),
            authentication: GitAuthentication::from_core(&normalize_authentication(authentication)),
        });
    }
}

/// Keeps only the fields the mode uses (no stale key path after switching to the agent). C#:
/// `RemoteAuthenticationStore.Normalize`.
fn normalize_authentication(authentication: &sgd_core::GitAuthentication) -> sgd_core::GitAuthentication {
    match authentication.kind {
        GitAuthenticationKind::OpenSshKey => sgd_core::GitAuthentication {
            kind: authentication.kind,
            client_path: authentication.client_path.clone(),
            key_path: authentication.key_path.clone(),
        },
        GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant => sgd_core::GitAuthentication {
            kind: authentication.kind,
            client_path: authentication.client_path.clone(),
            key_path: None,
        },
        _ => sgd_core::GitAuthentication::new(authentication.kind),
    }
}

/// After a cancelled clone: removes what Git wrote. A folder that did not exist before is deleted; a folder that
/// existed (it was empty, the dialog checks) is emptied. Retries briefly while killed processes release files.
pub fn remove_partial_clone(destination: &Path, existed_before: bool) {
    for attempt in 0..10u64 {
        match try_remove(destination, existed_before) {
            Ok(()) => return,
            Err(_) => std::thread::sleep(Duration::from_millis(100 * (attempt + 1))),
        }
    }
}

fn try_remove(destination: &Path, existed_before: bool) -> std::io::Result<()> {
    if !destination.is_dir() {
        return Ok(());
    }
    clear_read_only(destination)?;
    if existed_before {
        for entry in std::fs::read_dir(destination)? {
            let path = entry?.path();
            if path.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
        Ok(())
    } else {
        std::fs::remove_dir_all(destination)
    }
}

fn clear_read_only(directory: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            clear_read_only(&path)?;
        } else {
            let mut permissions = entry.metadata()?.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                std::fs::set_permissions(&path, permissions)?;
            }
        }
    }
    Ok(())
}
