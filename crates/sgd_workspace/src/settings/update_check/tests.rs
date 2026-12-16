//! Port of `UpdateCheckTests` and the user-agent test of `ReleaseVersionTests`
//! (tests/SimpleGit.Workspace.Tests/UpdateCheckTests.cs). The HTTP client is a fake that never touches the network;
//! `ManualClock` plays the C# `ManualTime` and the GPUI test executor plays the UI thread.
//!
//! Not ported: `The_shell_never_checks_by_itself` (there is no shell yet; `a_check_that_was_never_enabled_*` covers
//! the same promise for the check itself, and the wiring is the lead's).

use std::sync::Mutex;

use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::operations::OperationOptions;
use crate::platform::{HttpTextResponse, ShellLaunchError};
use crate::settings::{AppSettings, SettingsLocation};
use crate::threading::ManualClock;

type Answer = Arc<dyn Fn(Duration) -> anyhow::Result<HttpTextResponse> + Send + Sync>;

/// An HTTP client that never touches the network: it records each request and answers as told.
struct FakeHttp {
    requests: Mutex<Vec<(String, String, String, Duration)>>,
    answer: Mutex<Answer>,
}

impl FakeHttp {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            answer: Mutex::new(Arc::new(|_| {
                Ok(HttpTextResponse { status_code: 200, body: release("v0.35.0", false, false, None) })
            })),
        })
    }

    fn answer_with(&self, answer: impl Fn(Duration) -> anyhow::Result<HttpTextResponse> + Send + Sync + 'static) {
        *self.answer.lock().unwrap() = Arc::new(answer);
    }

    fn answer_release(&self, tag: &str) {
        let body = release(tag, false, false, None);
        self.answer_with(move |_| Ok(HttpTextResponse { status_code: 200, body: body.clone() }));
    }

    fn requests(&self) -> Vec<(String, String, String, Duration)> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpFetcher for FakeHttp {
    fn get_text(
        &self,
        uri: &str,
        user_agent: &str,
        accept: &str,
        timeout: Duration,
    ) -> anyhow::Result<HttpTextResponse> {
        self.requests.lock().unwrap().push((uri.into(), user_agent.into(), accept.into(), timeout));
        // Not called under the lock: an answer that panics must not poison it.
        let answer = self.answer.lock().unwrap().clone();
        answer(timeout)
    }
}

/// The fields of GitHub's answer the check reads, with others around them as GitHub sends.
fn release(tag: &str, draft: bool, prerelease: bool, url: Option<&str>) -> String {
    serde_json::json!({
        "url": "https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/1",
        "id": 1,
        "html_url": url.map(str::to_string).unwrap_or_else(|| format!(
            "https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/{tag}")),
        "tag_name": tag,
        "name": format!("Simple Git Desktop {tag}"),
        "draft": draft,
        "prerelease": prerelease,
        "assets": [],
        "body": "Notes",
    })
    .to_string()
}

/// A launcher that records what it was asked to open.
#[derive(Default)]
struct RecordingLauncher {
    calls: Mutex<Vec<String>>,
    panic_next: std::sync::atomic::AtomicBool,
}

impl RecordingLauncher {
    /// The next launch panics (a fault of the platform's launcher, as the worker sees it).
    fn panic_on_next_launch(&self) {
        self.panic_next.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: String) -> Result<(), ShellLaunchError> {
        if self.panic_next.swap(false, std::sync::atomic::Ordering::SeqCst) {
            panic!("the launcher failed");
        }
        self.calls.lock().unwrap().push(call);
        Ok(())
    }
}

impl ShellLauncher for RecordingLauncher {
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("folder {path}"))
    }
    fn reveal_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("reveal {path}"))
    }
    fn open_terminal(&self, directory: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("terminal {directory}"))
    }
    fn open_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("file {path}"))
    }
    fn open_uri(&self, uri: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("uri {uri}"))
    }
}

/// An update check over throwaway settings, a manual clock, a recording launcher and a fake HTTP client.
struct UpdateFixture {
    _root: tempfile::TempDir,
    clock: Arc<ManualClock>,
    settings: Entity<SettingsStore>,
    operations: Entity<OperationTracker>,
    launcher: Arc<RecordingLauncher>,
    http: Arc<FakeHttp>,
    check: Entity<UpdateCheck>,
}

impl UpdateFixture {
    fn new(cx: &mut VisualTestContext) -> Self {
        Self::with(|_| {}, "0.34.0", true, cx)
    }

    fn with(seed: impl FnOnce(&mut AppSettings), running: &str, enable: bool, cx: &mut VisualTestContext) -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new();
        let location = SettingsLocation::new(root.path().join("settings.json"));
        let settings = cx.new(|_| {
            let mut store = SettingsStore::with_clock(location, clock.clone());
            store.load();
            store
        });
        settings.update(cx, |store, cx| store.update_in(cx, seed));
        let operations = cx.new(OperationTracker::new);
        let launcher = Arc::new(RecordingLauncher::default());
        let http = FakeHttp::new();
        let check = Self::build(&settings, &operations, &launcher, &clock, &http, running, enable, false, cx);
        Self { _root: root, clock, settings, operations, launcher, http, check }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        settings: &Entity<SettingsStore>,
        operations: &Entity<OperationTracker>,
        launcher: &Arc<RecordingLauncher>,
        clock: &Arc<ManualClock>,
        http: &Arc<FakeHttp>,
        running: &str,
        enable: bool,
        packaged: bool,
        cx: &mut VisualTestContext,
    ) -> Entity<UpdateCheck> {
        let check = cx.new(|cx| {
            UpdateCheck::new(
                settings.clone(),
                operations.clone(),
                launcher.clone(),
                clock.clone(),
                ReleaseVersion::parse(running),
                packaged,
                cx,
            )
        });
        if enable {
            let http = http.clone();
            check.update(cx, |check, cx| check.enable(http, cx));
        }
        check
    }

    /// Another check over the same settings and clock, as after a restart.
    fn new_check(
        &self,
        running: &str,
        enable: bool,
        packaged: bool,
        cx: &mut VisualTestContext,
    ) -> Entity<UpdateCheck> {
        Self::build(
            &self.settings,
            &self.operations,
            &self.launcher,
            &self.clock,
            &self.http,
            running,
            enable,
            packaged,
            cx,
        )
    }

    /// Replaces the check by a new one; the old one is dropped, which stops its timer.
    fn restart(&mut self, cx: &mut VisualTestContext) {
        self.check = self.new_check("0.34.0", true, false, cx);
        cx.run_until_parked();
    }

    fn advance(&self, by: Duration, cx: &mut VisualTestContext) {
        self.clock.advance(by);
        cx.run_until_parked();
    }

    async fn check(&self, cx: &mut VisualTestContext) -> UpdateCheckOutcome {
        let task = self.check.update(cx, |check, cx| check.check_if_due(cx));
        let outcome = task.await;
        cx.run_until_parked();
        outcome
    }

    fn notice(&self, cx: &mut VisualTestContext) -> Option<String> {
        self.operations.read_with(cx, |tracker, _| tracker.notice().map(|notice| notice.to_string()))
    }

    fn notice_labels(&self, cx: &mut VisualTestContext) -> Vec<String> {
        self.operations.read_with(cx, |tracker, _| {
            tracker.notice_actions().iter().map(|action| action.label.to_string()).collect()
        })
    }

    fn clear_notice(&self, cx: &mut VisualTestContext) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(None, Vec::new(), cx));
        cx.run_until_parked();
    }

    fn press(&self, label: &str, cx: &mut VisualTestContext) {
        self.operations.update_in(cx, |tracker, window, cx| tracker.run_notice_action(label, window, cx));
        cx.run_until_parked();
    }

    fn start_operation(
        &self,
        text: &str,
        options: OperationOptions,
        cx: &mut VisualTestContext,
    ) -> crate::operations::OperationHandle {
        let text = text.to_string();
        self.operations.update(cx, |tracker, cx| tracker.start(text, options, cx)).expect("start")
    }

    fn complete(&self, handle: &crate::operations::OperationHandle, notice: Option<&str>, cx: &mut VisualTestContext) {
        let notice = notice.map(|text| SharedString::from(text.to_string()));
        self.operations.update(cx, |tracker, cx| tracker.complete(handle.id(), notice, Vec::new(), cx));
        cx.run_until_parked();
    }

    fn setting<R>(&self, cx: &mut VisualTestContext, read: impl FnOnce(&AppSettings) -> R) -> R {
        self.settings.read_with(cx, |store, _| read(store.current()))
    }

    fn pending(&self, cx: &mut VisualTestContext) -> Option<AvailableUpdate> {
        self.check.read_with(cx, |check, _| check.pending().cloned())
    }

    fn scheduled_runs(&self, cx: &mut VisualTestContext) -> usize {
        self.check.read_with(cx, |check, _| check.scheduled_runs())
    }

    fn scheduled_outcome(&self, cx: &mut VisualTestContext) -> Option<UpdateCheckOutcome> {
        self.check.read_with(cx, |check, _| check.last_scheduled_outcome())
    }

    /// Writes the settings out before the folder goes.
    fn finish(self, cx: &mut VisualTestContext) {
        self.settings.read_with(cx, |store, _| store.flush());
    }
}

fn start_time() -> DateTime<Utc> {
    ManualClock::new().now()
}

const RELEASE_PAGE: &str = "https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0";

#[gpui::test]
async fn a_newer_release_is_offered_in_the_status_row_with_download_and_skip(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    let outcome = test.check(cx).await;

    assert_eq!(outcome, UpdateCheckOutcome::Available);
    let requests = test.http.requests();
    assert_eq!(requests.len(), 1);
    // One GET of the public releases/latest document; the product and version are all the request says.
    let (uri, user_agent, accept, timeout) = &requests[0];
    assert_eq!(uri, "https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest");
    assert_eq!(user_agent, "SimpleGitDesktop/0.34.0");
    assert_eq!(accept, "application/vnd.github+json");
    assert_eq!(*timeout, UpdateCheck::REQUEST_LIMIT);
    assert_eq!(test.setting(cx, |settings| settings.last_update_check), Some(start_time().fixed_offset()));

    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));
    assert_eq!(test.notice_labels(cx), ["Download", "Skip this version"]);
    test.operations.read_with(cx, |tracker, _| {
        assert!(
            tracker.notice_actions().iter().all(|action| action.tooltip.as_ref().is_some_and(|tip| !tip.is_empty()))
        );
        assert!(!tracker.has_error());
    });

    test.press("Download", cx);
    assert_eq!(test.launcher.calls(), [format!("uri {RELEASE_PAGE}")]);
    assert_eq!(test.notice(cx), None);
    assert_eq!(test.setting(cx, |settings| settings.skipped_update.clone()), None);
    test.finish(cx);
}

#[gpui::test]
async fn skip_this_version_hides_that_release_but_not_a_later_one(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let mut test = UpdateFixture::new(cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    test.press("Skip this version", cx);
    assert_eq!(test.setting(cx, |settings| settings.skipped_update.clone()).as_deref(), Some("v0.35.0"));
    assert_eq!(test.notice(cx), None);
    assert!(test.launcher.calls().is_empty());

    // Restarted before the clock moves, so the first run's daily timer does not ask first.
    test.restart(cx);
    test.advance(UpdateCheck::INTERVAL, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Skipped);
    assert_eq!(test.notice(cx), None);

    test.http.answer_release("v0.36.0");
    test.restart(cx);
    test.advance(UpdateCheck::INTERVAL, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.36.0 is available"));
    test.finish(cx);
}

#[test]
fn the_same_or_an_older_release_is_not_offered() {
    for (tag, running) in [("v0.34.0", "0.34.0"), ("0.34.0", "0.34.0"), ("v0.33.0", "0.34.0"), ("v0.34.0", "0.34.1")] {
        assert_eq!(
            UpdateCheck::decide(
                &ReleaseInfo::new(tag, None, false, false),
                ReleaseVersion::parse(running).as_ref(),
                None
            ),
            (UpdateCheckOutcome::UpToDate, None),
            "{tag} vs {running}"
        );
    }
}

#[test]
fn a_development_build_of_the_next_version_is_offered_that_release() {
    let running = ReleaseVersion::parse("0.35.0-dev");
    let (outcome, update) =
        UpdateCheck::decide(&ReleaseInfo::new("v0.35.0", None, false, false), running.as_ref(), None);
    assert_eq!(outcome, UpdateCheckOutcome::Available);
    assert_eq!(update.unwrap().version.to_string(), "0.35.0");
}

#[test]
fn drafts_pre_releases_and_tags_that_are_not_versions_are_ignored() {
    for (tag, draft, pre_release) in [
        ("v0.35.0", true, false),
        ("v0.35.0", false, true),
        ("v0.35.0-rc.1", false, false),
        ("v0.36.0-beta", false, false),
        ("nightly", false, false),
        ("", false, false),
    ] {
        assert_eq!(
            UpdateCheck::decide(
                &ReleaseInfo::new(tag, None, draft, pre_release),
                ReleaseVersion::parse("0.34.0").as_ref(),
                None
            ),
            (UpdateCheckOutcome::UpToDate, None),
            "{tag}"
        );
    }
}

#[test]
fn an_unreadable_running_version_offers_nothing() {
    assert_eq!(
        UpdateCheck::decide(&ReleaseInfo::new("v9.0.0", None, false, false), None, None),
        (UpdateCheckOutcome::UpToDate, None)
    );
}

#[test]
fn a_skipped_tag_is_matched_as_text_or_as_a_version() {
    let release = ReleaseInfo::new("v0.35.0", None, false, false);
    let running = ReleaseVersion::parse("0.34.0");
    for skipped in ["v0.35.0", "0.35.0", "V0.35.0+build"] {
        assert_eq!(
            UpdateCheck::decide(&release, running.as_ref(), Some(skipped)).0,
            UpdateCheckOutcome::Skipped,
            "{skipped}"
        );
    }
    assert_eq!(UpdateCheck::decide(&release, running.as_ref(), Some("v0.34.0")).0, UpdateCheckOutcome::Available);
    assert_eq!(UpdateCheck::decide(&release, running.as_ref(), Some("nightly")).0, UpdateCheckOutcome::Available);
}

#[test]
fn download_opens_only_a_release_page_of_this_project_on_github() {
    let tag = "https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0";
    let kept = [
        (tag.to_string(), true),
        ("https://GITHUB.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), true),
        ("http://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://github.com:8443/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://example.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://github.com.example.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://user@github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://github.com/someone-else/simple-git-desktop/releases/tag/v0.35.0".to_string(), false),
        ("https://github.com/vladimirmoushkov/simple-git-desktop/archive/v0.35.0.zip".to_string(), false),
        ("file:///C:/Windows/System32/calc.exe".to_string(), false),
        ("not a url".to_string(), false),
    ];
    for (url, is_kept) in kept {
        let expected =
            if is_kept { Url::parse(&url).unwrap() } else { Url::parse(UpdateCheck::RELEASES_PAGE).unwrap() };
        assert_eq!(UpdateCheck::page_for(Some(&url)), expected, "{url}");
    }
    assert_eq!(UpdateCheck::page_for(None), Url::parse(UpdateCheck::RELEASES_PAGE).unwrap());
}

#[test]
fn the_answer_is_read_from_githubs_release_json() {
    let info = UpdateCheck::parse_release(&release("v0.35.0", false, true, None)).unwrap();
    assert_eq!((info.tag.as_str(), info.draft, info.pre_release), ("v0.35.0", false, true));
    assert_eq!(info.html_url.as_deref(), Some(RELEASE_PAGE));
    assert_eq!(
        UpdateCheck::parse_release(r#"{"tag_name":"v1.0.0"}"#),
        Some(ReleaseInfo::new("v1.0.0", None, false, false))
    );
    for unreadable in ["", "{}", "[]", r#"{"tag_name":35}"#, r#"{"tag_name":"v0.35"#, "<html></html>"] {
        assert_eq!(UpdateCheck::parse_release(unreadable), None, "{unreadable}");
    }
}

#[test]
fn the_user_agent_names_only_the_product_and_its_version() {
    // C#: ReleaseVersionTests.The_running_version_is_the_entry_assemblys_and_the_user_agent_names_only_it.
    assert_eq!(UpdateCheck::user_agent(ReleaseVersion::parse("0.34.0+4e5c8b6").as_ref()), "SimpleGitDesktop/0.34.0");
    assert_eq!(
        UpdateCheck::user_agent(ReleaseVersion::parse("v0.35.0-beta.1").as_ref()),
        "SimpleGitDesktop/0.35.0-beta.1"
    );
    assert_eq!(UpdateCheck::user_agent(None), "SimpleGitDesktop/0.0.0");
}

#[gpui::test]
async fn at_most_one_request_in_24_hours_also_across_restarts(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let mut test = UpdateFixture::new(cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    test.clear_notice(cx);

    assert_eq!(test.check(cx).await, UpdateCheckOutcome::NotDue);
    // Each restart comes before the clock moves, so no daily timer of an earlier run asks first.
    test.restart(cx);
    test.advance(Duration::from_secs(23 * 3600), cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::NotDue);
    assert_eq!(test.http.requests().len(), 1);
    assert_eq!(test.notice(cx), None);

    test.restart(cx);
    test.advance(Duration::from_secs(3600), cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.http.requests().len(), 2);
    assert_eq!(
        test.setting(cx, |settings| settings.last_update_check),
        Some((start_time() + TimeDelta::from_std(UpdateCheck::INTERVAL).unwrap()).fixed_offset())
    );
    test.finish(cx);
}

#[test]
fn a_clock_moved_back_past_the_last_request_makes_it_due() {
    let start = start_time();
    let at = |time: DateTime<Utc>| Some(time.fixed_offset());
    assert!(UpdateCheck::is_due(None, start));
    assert!(!UpdateCheck::is_due(at(start), start + TimeDelta::seconds((23.9 * 3600.0) as i64)));
    assert!(UpdateCheck::is_due(at(start), start + TimeDelta::hours(24)));
    assert!(UpdateCheck::is_due(at(start + TimeDelta::days(30)), start));
}

#[gpui::test]
async fn with_the_setting_off_nothing_is_asked(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::with(|settings| settings.check_for_updates = false, "0.34.0", true, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::TurnedOff);
    test.advance(Duration::from_secs(3 * 24 * 3600), cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::TurnedOff);
    assert!(test.http.requests().is_empty());
    assert_eq!(test.setting(cx, |settings| settings.last_update_check), None);
    assert_eq!(test.notice(cx), None);
    test.finish(cx);
}

#[gpui::test]
async fn the_store_edition_never_asks_even_when_handed_a_client(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::with(|_| {}, "0.34.0", false, cx);
    let store = test.new_check("0.34.0", false, true, cx);
    let http = test.http.clone();
    store.update(cx, |check, cx| check.enable(http, cx));
    assert!(!store.read_with(cx, |check, _| check.is_offered()));
    assert!(!store.read_with(cx, |check, _| check.is_enabled()));
    let outcome = store.update(cx, |check, cx| check.check_if_due(cx)).await;
    assert_eq!(outcome, UpdateCheckOutcome::Packaged);
    store.update(cx, |check, cx| check.start_after_startup(false, cx));
    test.advance(Duration::from_secs(2 * 24 * 3600), cx);
    assert_eq!(store.read_with(cx, |check, _| check.scheduled_runs()), 0);
    assert!(test.http.requests().is_empty());
    test.finish(cx);
}

#[gpui::test]
async fn without_the_apps_client_nothing_is_asked(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::with(|_| {}, "0.34.0", false, cx);
    assert!(test.check.read_with(cx, |check, _| check.is_offered()));
    assert!(!test.check.read_with(cx, |check, _| check.is_enabled()));
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::NotEnabled);
    assert!(test.http.requests().is_empty());
    test.finish(cx);
}

#[gpui::test]
async fn a_check_that_was_never_enabled_never_asks_when_started_and_time_passes(cx: &mut TestAppContext) {
    // Tests, self-checks and renders build the shell without the desktop app's start: no client, no request.
    let cx = cx.add_empty_window();
    let test = UpdateFixture::with(|_| {}, "0.34.0", false, cx);
    test.check.update(cx, |check, cx| check.start_after_startup(false, cx));
    test.advance(Duration::from_secs(2 * 24 * 3600), cx);
    assert_eq!(test.scheduled_runs(cx), 0);
    assert!(test.http.requests().is_empty());
    assert!(test.setting(cx, |settings| settings.check_for_updates));
    assert_eq!(test.setting(cx, |settings| settings.last_update_check), None);
    test.finish(cx);
}

#[gpui::test]
async fn failures_are_silent_and_not_retried_before_the_next_interval(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    // (what, status, body); status 0 is "offline" and -1 a refused connection.
    let answers: [(&str, i32, &str); 12] = [
        ("rate limit", 403, "{\"message\":\"API rate limit exceeded\"}"),
        ("too many requests", 429, ""),
        ("no release yet", 404, "{\"message\":\"Not Found\"}"),
        ("server error", 500, ""),
        ("a redirect not followed", 302, ""),
        ("HTML", 200, "<html><body>Sign in</body></html>"),
        ("an empty object", 200, "{}"),
        ("an array", 200, "[]"),
        ("a number for the tag", 200, "{\"tag_name\":35}"),
        ("truncated JSON", 200, "{\"tag_name\":\"v0.35"),
        ("offline", 0, ""),
        ("a refused connection", -1, ""),
    ];
    for (what, status, body) in answers {
        let test = UpdateFixture::new(cx);
        let body = body.to_string();
        test.http.answer_with(move |_| match status {
            0 => Err(anyhow::anyhow!("No such host is known.")),
            -1 => Err(anyhow::anyhow!("Connection refused")),
            status => Ok(HttpTextResponse { status_code: status as u16, body: body.clone() }),
        });
        let outcome = test.check(cx).await;
        assert_eq!(outcome, UpdateCheckOutcome::Failed, "{what}");
        assert_eq!(test.notice(cx), None, "{what}");
        test.operations.read_with(cx, |tracker, _| {
            assert!(!tracker.has_error(), "{what}");
            assert!(!tracker.is_busy(), "{what}");
        });
        assert_eq!(
            test.setting(cx, |settings| settings.last_update_check),
            Some(start_time().fixed_offset()),
            "{what}"
        );

        assert_eq!(test.check(cx).await, UpdateCheckOutcome::NotDue, "{what}");
        assert_eq!(test.http.requests().len(), 1, "{what}");
        test.finish(cx);
    }
}

#[gpui::test]
async fn a_check_that_panics_is_a_failed_check_and_the_next_one_works(cx: &mut TestAppContext) {
    // A panic on the worker would end the app on Windows. Here it is a check that failed: it never says "up to date",
    // offers nothing, and the next check (a day later) asks again.
    let cx = cx.add_empty_window();
    let mut test = UpdateFixture::new(cx);
    test.http.answer_with(|_| panic!("the answer could not be read"));
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Failed);
    assert_eq!(test.notice(cx), None);
    assert!(test.pending(cx).is_none());
    test.operations.read_with(cx, |tracker, _| assert!(!tracker.is_busy()));
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::NotDue);

    test.http.answer_release("v0.36.0");
    test.restart(cx);
    test.advance(UpdateCheck::INTERVAL, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.36.0 is available"));
    test.finish(cx);
}

#[gpui::test]
async fn a_launch_that_panics_is_an_error_in_the_status_row_and_the_next_one_works(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let mut test = UpdateFixture::new(cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    test.launcher.panic_on_next_launch();
    test.press("Download", cx);
    cx.run_until_parked();
    let error = test.operations.read_with(cx, |tracker, _| tracker.error().cloned()).expect("the panic is shown");
    // a launch has its own wording (L6 of the review of the guards), not the read text
    assert!(
        error.summary.starts_with("An internal error stopped this before it was known whether"),
        "{}",
        error.summary
    );
    assert!(!error.summary.contains("would have shown"), "{}", error.summary);
    assert_eq!(error.operation.as_deref(), Some("Download"));
    assert!(test.launcher.calls().is_empty());

    // The workers still work: the next check offers the release again, and Download opens it.
    test.operations.update(cx, |tracker, cx| tracker.dismiss_error(cx));
    test.clear_notice(cx);
    test.restart(cx);
    test.advance(UpdateCheck::INTERVAL, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    test.press("Download", cx);
    cx.run_until_parked();
    assert_eq!(test.launcher.calls().len(), 1);
    test.operations.read_with(cx, |tracker, _| assert!(!tracker.has_error()));
    test.finish(cx);
}

#[gpui::test]
async fn a_request_is_given_the_limit_as_its_time_and_a_timeout_is_a_silent_failure(cx: &mut TestAppContext) {
    // C#: A_request_that_does_not_answer_is_given_up_after_the_limit. A blocking fetch cannot be cancelled from
    // outside, so the limit travels with the call and the fetcher gives up when it has passed.
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    test.http.answer_with(|timeout| {
        assert_eq!(timeout, Duration::from_secs(10));
        Err(anyhow::anyhow!("timed out after {timeout:?}"))
    });
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Failed);
    assert_eq!(test.http.requests()[0].3, UpdateCheck::REQUEST_LIMIT);
    assert_eq!(test.notice(cx), None);
    test.operations.read_with(cx, |tracker, _| assert!(!tracker.has_error()));
    test.finish(cx);
}

#[gpui::test]
async fn the_notice_waits_for_another_notice_to_go(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    let actions = vec![NoticeAction::new("Speed up", |_, _| {}), NoticeAction::new("Not now", |_, _| {})];
    test.operations.update(cx, |tracker, cx| {
        tracker.show_notice(Some("Speed up Git for 3 repositories in your list?".into()), actions, cx)
    });

    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx).as_deref(), Some("Speed up Git for 3 repositories in your list?"));
    assert!(test.pending(cx).is_some());

    test.press("Not now", cx);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));
    assert!(test.pending(cx).is_none());

    // Shown once: replacing it does not bring it back.
    test.operations.update(cx, |tracker, cx| tracker.show_notice(Some("Settings saved".into()), Vec::new(), cx));
    test.clear_notice(cx);
    assert_eq!(test.notice(cx), None);
    test.finish(cx);
}

#[gpui::test]
async fn the_notice_waits_for_a_user_operation_but_not_for_a_background_read(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let mut test = UpdateFixture::new(cx);
    let fetch = test.start_operation("Fetching origin…", OperationOptions::WRITE, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx), None);
    test.complete(&fetch, None, cx);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));

    test.clear_notice(cx);
    test.restart(cx);
    test.advance(UpdateCheck::INTERVAL, cx);
    let refresh = test.start_operation("Reading status…", OperationOptions::BACKGROUND_READ, cx);
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));
    test.complete(&refresh, None, cx);
    test.finish(cx);
}

#[gpui::test]
async fn a_notice_button_that_starts_an_operation_keeps_the_row_for_it(cx: &mut TestAppContext) {
    // The row's change is handled later, as if posted to the UI thread: "Speed up" clears its notice and starts its
    // operation first (its own work is deferred too: a notice action runs inside the tracker's update).
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    let tracker = test.operations.downgrade();
    let started = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = started.clone();
    let speed_up = NoticeAction::new("Speed up", move |_, cx| {
        let (tracker, slot) = (tracker.clone(), slot.clone());
        cx.spawn(async move |cx| {
            let handle = tracker
                .update(cx, |tracker, cx| {
                    tracker.start("Speeding up Git for 3 repositories…", OperationOptions::READ, cx)
                })
                .ok()
                .and_then(Result::ok);
            *slot.borrow_mut() = handle;
        })
        .detach();
    });
    test.operations.update(cx, |tracker, cx| {
        tracker.show_notice(
            Some("Speed up Git for 3 repositories in your list?".into()),
            vec![speed_up, NoticeAction::new("Not now", |_, _| {})],
            cx,
        )
    });
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    cx.run_until_parked();

    test.press("Speed up", cx);
    let handle = started.borrow_mut().take().expect("the operation started");
    assert_eq!(test.notice(cx), None);
    assert!(test.pending(cx).is_some());
    test.complete(&handle, Some("Git speed-ups turned on for 3 repositories"), cx);
    assert_eq!(test.notice(cx).as_deref(), Some("Git speed-ups turned on for 3 repositories"));
    test.clear_notice(cx);
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));
    test.finish(cx);
}

#[gpui::test]
async fn an_error_in_the_row_keeps_the_notice_waiting_until_it_is_dismissed(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    test.operations
        .update(cx, |tracker, cx| tracker.report_error(OperationError::from_text("Push failed", Some("Push")), cx));
    assert_eq!(test.check(cx).await, UpdateCheckOutcome::Available);
    assert_eq!(test.notice(cx), None);
    test.operations.update(cx, |tracker, cx| tracker.dismiss_error(cx));
    cx.run_until_parked();
    assert_eq!(test.notice(cx).as_deref(), Some("Simple Git Desktop 0.35.0 is available"));
    test.finish(cx);
}

#[gpui::test]
async fn download_that_cannot_open_the_browser_reports_the_error(cx: &mut TestAppContext) {
    struct Refusing;
    impl ShellLauncher for Refusing {
        fn open_folder(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn reveal_file(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_terminal(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_file(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_uri(&self, _: &str) -> Result<(), ShellLaunchError> {
            Err(ShellLaunchError::new("The browser could not be started."))
        }
    }
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    let check = cx.new(|cx| {
        UpdateCheck::new(
            test.settings.clone(),
            test.operations.clone(),
            Arc::new(Refusing),
            test.clock.clone(),
            ReleaseVersion::parse("0.34.0"),
            false,
            cx,
        )
    });
    let http = test.http.clone();
    check.update(cx, |check, cx| check.enable(http, cx));
    assert_eq!(check.update(cx, |check, cx| check.check_if_due(cx)).await, UpdateCheckOutcome::Available);
    cx.run_until_parked();
    test.press("Download", cx);
    test.operations.read_with(cx, |tracker, _| {
        let error = tracker.error().expect("the failure is shown");
        assert_eq!(error.summary, "The browser could not be started.");
        assert_eq!(error.operation.as_deref(), Some("Download"));
    });
    test.finish(cx);
}

#[gpui::test]
async fn the_startup_check_waits_for_the_delay_and_then_runs_every_24_hours_while_open(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    test.check.update(cx, |check, cx| check.start_after_startup(false, cx));
    assert!(test.http.requests().is_empty());
    test.advance(UpdateCheck::STARTUP_DELAY - Duration::from_millis(1), cx);
    assert_eq!(test.scheduled_runs(cx), 0);
    test.advance(Duration::from_millis(1), cx);
    assert_eq!(test.scheduled_runs(cx), 1);
    assert_eq!(test.scheduled_outcome(cx), Some(UpdateCheckOutcome::Available));
    assert_eq!(test.http.requests().len(), 1);
    test.clear_notice(cx);

    test.advance(UpdateCheck::INTERVAL - Duration::from_secs(60), cx);
    assert_eq!(test.scheduled_runs(cx), 1);
    test.advance(Duration::from_secs(60), cx);
    assert_eq!(test.scheduled_runs(cx), 2);
    assert_eq!(test.scheduled_outcome(cx), Some(UpdateCheckOutcome::Available));
    assert_eq!(test.http.requests().len(), 2);
    test.finish(cx);
}

#[gpui::test]
async fn the_startup_check_waits_while_the_workspace_opens_or_an_operation_runs(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::new(cx);
    // The check's own tracker is the one the row shows: a user operation in it holds the startup check back.
    let read = test.start_operation("Reading status…", OperationOptions::READ, cx);
    test.check.update(cx, |check, cx| check.start_after_startup(true, cx));
    test.advance(Duration::from_secs(5 * 60), cx);
    assert_eq!(test.scheduled_runs(cx), 0);

    test.check.update(cx, |check, cx| check.set_workspace_opening(false, cx));
    test.advance(Duration::from_secs(5 * 60), cx);
    assert_eq!(test.scheduled_runs(cx), 0, "the operation still runs");

    test.complete(&read, None, cx);
    test.advance(UpdateCheck::STARTUP_DELAY, cx);
    assert_eq!(test.scheduled_runs(cx), 1);
    assert_eq!(test.scheduled_outcome(cx), Some(UpdateCheckOutcome::Available));
    test.finish(cx);
}

#[gpui::test]
async fn turning_the_setting_on_checks_soon(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let test = UpdateFixture::with(|settings| settings.check_for_updates = false, "0.34.0", true, cx);
    test.settings.update(cx, |store, cx| store.update_in(cx, |settings| settings.check_for_updates = true));
    cx.run_until_parked();
    test.advance(UpdateCheck::STARTUP_DELAY, cx);
    assert_eq!(test.scheduled_outcome(cx), Some(UpdateCheckOutcome::Available));
    assert_eq!(test.http.requests().len(), 1);
    test.finish(cx);
}

#[gpui::test]
async fn the_settings_file_keeps_the_choices(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("settings.json");
    std::fs::write(&path, "{\"Theme\":\"Dark\"}").unwrap();
    let start = start_time().fixed_offset();
    let mut store = SettingsStore::new(SettingsLocation::new(&path));
    store.load();
    assert!(store.current().check_for_updates);
    store.update(|settings| {
        settings.check_for_updates = false;
        settings.last_update_check = Some(start);
        settings.skipped_update = Some("v0.35.0".into());
    });
    store.flush();
    let mut again = SettingsStore::new(SettingsLocation::new(&path));
    again.load();
    let kept =
        (again.current().check_for_updates, again.current().last_update_check, again.current().skipped_update.clone());
    assert_eq!(kept, (false, Some(start), Some("v0.35.0".to_string())));
    let _ = cx;
}
