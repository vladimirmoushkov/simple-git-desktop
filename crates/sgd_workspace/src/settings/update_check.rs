//! Port of `Settings/UpdateCheck.cs`.
//!
//! "Check for updates": asks GitHub for this project's latest release (`LATEST_RELEASE`) once after startup, when the
//! first checkout's reads are done, and while the app stays open again whenever 24 hours have passed since the last
//! request (the time is kept in settings, so restarts do not ask again sooner). A newer release shows the status-row
//! notice "Simple Git Desktop 0.35.0 is available" with Download and Skip this version, once the row is free. Every
//! failure is silent (one line in the debug log) and is not retried before the next 24 hours.
//!
//! It never checks in the Microsoft Store edition (`PackagedApp::is_packaged`), when the setting is off, or without
//! the HTTP client that only the desktop app's own start hands over (`UpdateCheck::enable`): tests, self-checks,
//! renders and benchmarks never reach the network. The request carries only `User-Agent: SimpleGitDesktop/0.34.0` and
//! an Accept header.
//!
//! A GPUI entity: the status row (through the operation tracker) shows what it finds. Deviations from the C#:
//! - the request runs on a background thread (`cx.background_spawn`) and the answer is applied on the UI thread;
//!   the request limit (10 s) is handed to the fetcher as its timeout (see `HttpFetcher`);
//! - the timer (`Clock::timer`, so tests use `ManualClock`) fires on another thread and wakes the entity through a
//!   channel, like the operation tracker's progress reports; a stale wake-up (an older timer) is ignored;
//! - `CheckIfDueAsync` returns a GPUI `Task<UpdateCheckOutcome>`; `LastScheduledRun` became `scheduled_runs` and
//!   `last_scheduled_outcome`;
//! - `StartAfterStartup(WorkspaceController)` is `start_after_startup(opening)` plus `set_workspace_opening`: this entity
//!   does not know the workspace controller, and the shell (`ShellViewModel`) reports its `is_opening`;
//! - there is no `Dispose`: dropping the entity drops the timer, the subscriptions and the pump task;
//! - the running version and the Store flag are constructor arguments (C# reads the entry assembly and
//!   `PackagedApp.IsPackaged`; tests replace both).

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task};
use url::Url;

use super::{ReleaseVersion, SettingsChanged, SettingsStore};
use crate::operations::{NoticeAction, OperationError, OperationEvent, OperationTracker};
use crate::platform::{HttpFetcher, ShellLauncher};
use crate::threading::{Clock, TimerHandle};

/// What one update check did (tests; only `Available` shows anything). C#: `UpdateCheckOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// No HTTP client was handed over: tests, self-checks, renders and benchmarks never check.
    NotEnabled,
    /// The Microsoft Store edition: the Store updates it.
    Packaged,
    /// "Check for updates" is off in Settings.
    TurnedOff,
    /// The last request was less than 24 hours ago (or one is running).
    NotDue,
    /// No usable answer: offline, a timeout, a rate limit, another status, an unreadable body. Nothing is shown.
    Failed,
    /// The latest release is not newer than the running version, or is a draft or a pre-release.
    UpToDate,
    /// A newer release whose tag "Skip this version" was chosen for.
    Skipped,
    /// A newer release: the status row offers it.
    Available,
}

/// The fields of GitHub's release answer the check reads. C#: `ReleaseInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub html_url: Option<String>,
    pub draft: bool,
    pub pre_release: bool,
}

impl ReleaseInfo {
    pub fn new(tag: &str, html_url: Option<&str>, draft: bool, pre_release: bool) -> Self {
        Self { tag: tag.to_string(), html_url: html_url.map(str::to_string), draft, pre_release }
    }
}

/// A release newer than the running version, and the page Download opens. C#: `AvailableUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: ReleaseVersion,
    pub tag: String,
    pub page: Url,
}

/// C#: `UpdateCheck`.
pub struct UpdateCheck {
    settings: Entity<SettingsStore>,
    operations: Entity<OperationTracker>,
    shell: Arc<dyn ShellLauncher>,
    clock: Arc<dyn Clock>,
    http: Option<Arc<dyn HttpFetcher>>,
    packaged: bool,
    running: Option<ReleaseVersion>,
    timer: Option<TimerHandle>,
    timer_generation: u64,
    wake: UnboundedSender<u64>,
    pending: Option<AvailableUpdate>,
    checking: bool,
    was_on: bool,
    startup_pending: bool,
    workspace_opening: bool,
    scheduled_runs: usize,
    last_scheduled_outcome: Option<UpdateCheckOutcome>,
    last_scheduled: Task<()>,
    _pump: Task<()>,
    _subscriptions: [Subscription; 2],
}

/// Emitted when a request has been answered (or failed) and its result applied. The status row follows the operation
/// tracker, not this; tests and anything that wants to know a check ended observe it.
pub struct UpdateChecked(pub UpdateCheckOutcome);

impl EventEmitter<UpdateChecked> for UpdateCheck {}

impl UpdateCheck {
    pub const PROJECT_SLUG: &'static str = "vladimirmoushkov/simple-git-desktop";

    /// The project's home on GitHub: the app icon in the window's top-left corner opens it.
    pub const PROJECT_PAGE: &'static str = "https://github.com/vladimirmoushkov/simple-git-desktop";

    /// GitHub's latest published release (drafts and pre-releases are never "latest").
    pub const LATEST_RELEASE: &'static str =
        "https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest";

    /// Where Download goes when the answer's page is not a release page of this project.
    pub const RELEASES_PAGE: &'static str = "https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest";

    pub const ACCEPT: &'static str = "application/vnd.github+json";

    /// At most one request per this interval, whatever the answer.
    pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

    /// The request gives up after this long.
    pub const REQUEST_LIMIT: Duration = Duration::from_secs(10);

    /// The startup check waits this long after the first checkout's reads, so it is never in their way.
    pub const STARTUP_DELAY: Duration = Duration::from_secs(5);

    pub const SETTING_LABEL: &'static str = "Check for updates";

    pub const SETTING_HINT: &'static str =
        "Once a day, asks api.github.com for the latest release. Nothing about you or your repositories is sent.";

    /// `running` is the version of this process (`None` when it cannot be read: nothing is offered then);
    /// `packaged` is `PackagedApp::is_packaged()` (the Store edition never checks).
    pub fn new(
        settings: Entity<SettingsStore>,
        operations: Entity<OperationTracker>,
        shell: Arc<dyn ShellLauncher>,
        clock: Arc<dyn Clock>,
        running: Option<ReleaseVersion>,
        packaged: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let (wake, mut woken) = unbounded::<u64>();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(generation) = woken.next().await {
                if this.update(cx, |check, cx| check.run_scheduled(generation, cx)).is_err() {
                    break;
                }
            }
        });
        let on_settings = cx.subscribe(&settings, |check, _, _: &SettingsChanged, cx| check.on_settings_changed(cx));
        let on_row = cx.subscribe(&operations, |check, _, _: &OperationEvent, cx| check.on_row_changed(cx));
        Self {
            settings,
            operations,
            shell,
            clock,
            http: None,
            packaged,
            running,
            timer: None,
            timer_generation: 0,
            wake,
            pending: None,
            checking: false,
            was_on: false,
            startup_pending: false,
            workspace_opening: false,
            scheduled_runs: 0,
            last_scheduled_outcome: None,
            last_scheduled: Task::ready(()),
            _pump: pump,
            _subscriptions: [on_settings, on_row],
        }
    }

    /// Settings shows "Check for updates": everywhere but the Microsoft Store edition.
    pub fn is_offered(&self) -> bool {
        !self.packaged
    }

    /// The desktop app handed over its HTTP client and this is not the Store edition.
    pub fn is_enabled(&self) -> bool {
        self.http.is_some() && !self.packaged
    }

    /// The running version (tests read it back).
    pub fn running(&self) -> Option<&ReleaseVersion> {
        self.running.as_ref()
    }

    /// The notice found, waiting for the status row to be free (tests).
    pub fn pending(&self) -> Option<&AvailableUpdate> {
        self.pending.as_ref()
    }

    /// How many checks a timer started (C#: `LastScheduledRun` changed identity each time; tests count).
    pub fn scheduled_runs(&self) -> usize {
        self.scheduled_runs
    }

    /// What the last check a timer started did, once it has finished.
    pub fn last_scheduled_outcome(&self) -> Option<UpdateCheckOutcome> {
        self.last_scheduled_outcome
    }

    /// "SimpleGitDesktop/0.34.0": the product and version, nothing else.
    pub fn user_agent(version: Option<&ReleaseVersion>) -> String {
        format!("SimpleGitDesktop/{}", version.map(ToString::to_string).unwrap_or_else(|| "0.0.0".to_string()))
    }

    /// "Simple Git Desktop 0.35.0 is available".
    pub fn notice_text(version: &ReleaseVersion) -> String {
        format!("Simple Git Desktop {version} is available")
    }

    /// Hands over the HTTP client. Only the desktop app's own start calls this, before the shell starts; ignored in
    /// the Store edition.
    pub fn enable(&mut self, http: Arc<dyn HttpFetcher>, cx: &mut Context<Self>) {
        if self.packaged {
            return;
        }
        self.http = Some(http);
        self.was_on = self.settings.read(cx).current().check_for_updates;
    }

    /// The startup check: once the first checkout's reads are done (nothing opening, nothing running), it waits
    /// `STARTUP_DELAY` and then checks if 24 hours have passed. Does nothing unless enabled. `workspace_opening` is
    /// the workspace's `is_opening` now; report its changes with `set_workspace_opening`.
    pub fn start_after_startup(&mut self, workspace_opening: bool, cx: &mut Context<Self>) {
        if !self.is_enabled() {
            return;
        }
        self.workspace_opening = workspace_opening;
        self.startup_pending = true;
        self.try_start(cx);
    }

    /// The workspace started or finished opening a checkout (C#: its `IsOpening` property changing).
    pub fn set_workspace_opening(&mut self, opening: bool, cx: &mut Context<Self>) {
        self.workspace_opening = opening;
        self.try_start(cx);
    }

    fn try_start(&mut self, cx: &mut Context<Self>) {
        if !self.startup_pending || self.workspace_opening || self.operations.read(cx).is_busy() {
            return;
        }
        self.startup_pending = false;
        self.schedule(Self::STARTUP_DELAY);
    }

    /// Asks GitHub if the check is enabled, on, and due; offers a newer release in the status row. Never fails. The
    /// next check is scheduled 24 hours after this request (or after the last one, when this one was not due).
    pub fn check_if_due(&mut self, cx: &mut Context<Self>) -> Task<UpdateCheckOutcome> {
        if self.packaged {
            return Task::ready(UpdateCheckOutcome::Packaged);
        }
        let Some(http) = self.http.clone() else { return Task::ready(UpdateCheckOutcome::NotEnabled) };
        if self.checking {
            return Task::ready(UpdateCheckOutcome::NotDue);
        }
        let (enabled, last) = {
            let settings = self.settings.read(cx).current();
            (settings.check_for_updates, settings.last_update_check)
        };
        if !enabled {
            self.schedule_next(cx);
            return Task::ready(UpdateCheckOutcome::TurnedOff);
        }
        let now = self.clock.now();
        if !Self::is_due(last, now) {
            self.schedule_next(cx);
            return Task::ready(UpdateCheckOutcome::NotDue);
        }
        self.checking = true;
        // Recorded before the request: whatever happens, the next one waits 24 hours.
        self.settings.update(cx, |store, cx| {
            store.update_in(cx, |settings| settings.last_update_check = Some(now.fixed_offset()))
        });
        let running = self.running.clone();
        let fetch =
            cx.background_spawn(crate::threading::caught(async move { fetch_release(&*http, running.as_ref()) }));
        cx.spawn(async move |this, cx| {
            // A check that panicked is a failed check: it never says "up to date" and offers nothing.
            let release = fetch
                .await
                .inspect_err(|error| log::error!("the update check failed: {}", error.detail()))
                .ok()
                .flatten();
            this.update(cx, |check, cx| check.finish_check(release, cx)).unwrap_or(UpdateCheckOutcome::Failed)
        })
    }

    fn finish_check(&mut self, release: Option<ReleaseInfo>, cx: &mut Context<Self>) -> UpdateCheckOutcome {
        let outcome = match release {
            None => UpdateCheckOutcome::Failed,
            Some(release) => {
                let skipped = self.settings.read(cx).current().skipped_update.clone();
                let (outcome, update) = Self::decide(&release, self.running.as_ref(), skipped.as_deref());
                if let Some(update) = update {
                    self.offer(update, cx);
                }
                outcome
            }
        };
        self.checking = false;
        self.schedule_next(cx);
        cx.emit(UpdateChecked(outcome));
        outcome
    }

    /// Due when never checked, 24 hours after the last request, or when the clock went back past it.
    pub fn is_due(last: Option<DateTime<FixedOffset>>, now: DateTime<Utc>) -> bool {
        match last {
            None => true,
            Some(previous) => {
                let previous = previous.with_timezone(&Utc);
                now - previous >= TimeDelta::from_std(Self::INTERVAL).unwrap() || previous > now
            }
        }
    }

    /// What a release means for `running`: drafts, pre-releases (by flag or by a pre-release tag) and tags that are
    /// not versions are ignored; a newer version is offered unless `skipped` names it.
    pub fn decide(
        release: &ReleaseInfo,
        running: Option<&ReleaseVersion>,
        skipped: Option<&str>,
    ) -> (UpdateCheckOutcome, Option<AvailableUpdate>) {
        if release.draft || release.pre_release {
            return (UpdateCheckOutcome::UpToDate, None);
        }
        let Some(version) = ReleaseVersion::parse(&release.tag).filter(|version| !version.is_pre_release()) else {
            return (UpdateCheckOutcome::UpToDate, None);
        };
        if running.is_none_or(|running| version <= *running) {
            return (UpdateCheckOutcome::UpToDate, None);
        }
        if let Some(skipped) = skipped
            && (skipped == release.tag
                || ReleaseVersion::parse(skipped).is_some_and(|skipped| skipped.cmp(&version).is_eq()))
        {
            return (UpdateCheckOutcome::Skipped, None);
        }
        let update =
            AvailableUpdate { page: Self::page_for(release.html_url.as_deref()), version, tag: release.tag.clone() };
        (UpdateCheckOutcome::Available, Some(update))
    }

    /// The answer's release page when it is one of this project's pages on github.com over HTTPS; else the releases
    /// page.
    pub fn page_for(html_url: Option<&str>) -> Url {
        let releases = || Url::parse(Self::RELEASES_PAGE).expect("the releases page is a URL");
        let Some(page) = html_url.and_then(|text| Url::parse(text).ok()) else { return releases() };
        let release_page = page.scheme() == "https"
            && page.port().is_none()
            && page.host_str().is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
            && page.username().is_empty()
            && page.password().is_none()
            && page.path().to_lowercase().starts_with(&format!("/{}/releases/", Self::PROJECT_SLUG));
        if release_page { page } else { releases() }
    }

    /// Reads GitHub's release JSON; `None` when it is not an object with a string `tag_name`.
    pub fn parse_release(json: &str) -> Option<ReleaseInfo> {
        let document: serde_json::Value = serde_json::from_str(json).ok()?;
        let root = document.as_object()?;
        let tag = root.get("tag_name")?.as_str()?;
        Some(ReleaseInfo {
            tag: tag.to_string(),
            html_url: root.get("html_url").and_then(|url| url.as_str()).map(str::to_string),
            draft: root.get("draft").and_then(|value| value.as_bool()).unwrap_or(false),
            pre_release: root.get("prerelease").and_then(|value| value.as_bool()).unwrap_or(false),
        })
    }

    // ------------------------------------------------------------------ the notice

    /// Shows the notice now if the status row is free, else as soon as it is (no notice, no error, no user
    /// operation).
    fn offer(&mut self, update: AvailableUpdate, cx: &mut Context<Self>) {
        self.pending = Some(update);
        self.try_show(cx);
    }

    fn row_is_free(&self, cx: &Context<Self>) -> bool {
        let operations = self.operations.read(cx);
        operations.notice().is_none()
            && !operations.has_error()
            && operations.running().iter().all(|operation| operation.options().background)
    }

    /// The tracker's state changed (an operation started or ended, a notice or an error shown or cleared). Posted,
    /// not run now, so a notice button that clears the row and then starts its own operation keeps the row.
    fn on_row_changed(&mut self, cx: &mut Context<Self>) {
        self.try_start(cx);
        if self.pending.is_some() {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |check, cx| check.try_show(cx));
            })
            .detach();
        }
    }

    fn try_show(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_none() || !self.row_is_free(cx) {
            return;
        }
        let Some(update) = self.pending.take() else { return };
        let (enabled, skipped) = {
            let settings = self.settings.read(cx).current();
            (settings.check_for_updates, settings.skipped_update.clone())
        };
        if !enabled || skipped.as_deref() == Some(update.tag.as_str()) {
            return;
        }

        let shell = self.shell.clone();
        let tracker = self.operations.downgrade();
        let page = update.page.to_string();
        let download = NoticeAction::new("Download", move |_, cx| {
            let (shell, page, tracker) = (shell.clone(), page.clone(), tracker.clone());
            cx.spawn(async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(crate::threading::caught_into(async move { shell.open_uri(&page) }))
                    .await;
                if let Err(error) = result {
                    tracker
                        .update(cx, |tracker, cx| {
                            tracker.report_error(OperationError::from_text(error.message(), Some("Download")), cx)
                        })
                        .ok();
                }
            })
            .detach();
        })
        .with_tooltip("Open the release on GitHub to download it");

        let settings = self.settings.downgrade();
        let tag = update.tag.clone();
        let skip = NoticeAction::new("Skip this version", move |_, cx| {
            if let Some(settings) = settings.upgrade() {
                let tag = tag.clone();
                settings.update(cx, |store, cx| store.update_in(cx, |settings| settings.skipped_update = Some(tag)));
            }
        })
        .with_tooltip(format!("Don't offer {} again", update.version));

        let text = SharedString::from(Self::notice_text(&update.version));
        self.operations.update(cx, |operations, cx| operations.show_notice(Some(text), vec![download, skip], cx));
    }

    // ------------------------------------------------------------------ timing

    fn schedule(&mut self, delay: Duration) {
        if !self.is_enabled() {
            return;
        }
        self.timer_generation += 1;
        let generation = self.timer_generation;
        let wake = self.wake.clone();
        self.timer = Some(self.clock.timer(
            delay,
            Box::new(move || {
                let _ = wake.unbounded_send(generation);
            }),
        ));
    }

    /// The next check: 24 hours after the last request (at least a minute from now), or 24 hours from now.
    fn schedule_next(&mut self, cx: &mut Context<Self>) {
        let now = self.clock.now();
        let interval = TimeDelta::from_std(Self::INTERVAL).unwrap();
        let next = match self.settings.read(cx).current().last_update_check {
            Some(last) if last.with_timezone(&Utc) <= now => last.with_timezone(&Utc) + interval - now,
            _ => interval,
        };
        let minute = Duration::from_secs(60);
        self.schedule(next.to_std().map_or(minute, |next| next.max(minute)));
    }

    /// The timer fired (on the UI thread, through the pump): check, unless a newer timer replaced this one.
    fn run_scheduled(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.timer_generation {
            return;
        }
        self.timer = None;
        self.scheduled_runs += 1;
        let check = self.check_if_due(cx);
        self.last_scheduled = cx.spawn(async move |this, cx| {
            let outcome = check.await;
            let _ = this.update(cx, |check, _| check.last_scheduled_outcome = Some(outcome));
        });
    }

    /// "Check for updates" turned on in Settings: check soon (if 24 hours have passed since the last request).
    fn on_settings_changed(&mut self, cx: &mut Context<Self>) {
        let on = self.settings.read(cx).current().check_for_updates;
        if on == self.was_on {
            return;
        }
        self.was_on = on;
        if on {
            self.schedule(Self::STARTUP_DELAY);
        }
    }
}

/// One request (worker thread); `None` on any failure, which only the debug log mentions.
fn fetch_release(http: &dyn HttpFetcher, running: Option<&ReleaseVersion>) -> Option<ReleaseInfo> {
    let user_agent = UpdateCheck::user_agent(running);
    match http.get_text(UpdateCheck::LATEST_RELEASE, &user_agent, UpdateCheck::ACCEPT, UpdateCheck::REQUEST_LIMIT) {
        Ok(response) if response.status_code != 200 => {
            // 403 and 429 are GitHub's rate limits; 404 means no release yet. None is retried before the next interval.
            log::debug!("Update check: HTTP {}", response.status_code);
            None
        }
        Ok(response) => {
            let release = UpdateCheck::parse_release(&response.body);
            if release.is_none() {
                log::debug!("Update check: the answer could not be read");
            }
            release
        }
        Err(_) => {
            // Offline, a timeout, a TLS or proxy failure: silent by design.
            log::debug!("Update check: no answer");
            None
        }
    }
}

#[cfg(test)]
mod tests;
