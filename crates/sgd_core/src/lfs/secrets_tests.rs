//! A secret goes to the server it belongs to and to no other, and no message shows one. All tests of that are here.
//! Nothing is sent: the connection is a table of answers that writes down what each server was given.

use super::batch::Action;
use super::endpoint::Endpoint;
use super::http::*;
use crate::Git;
use crate::network_auth::{CredentialStore, StoredCredential, origin_of};
use std::sync::Mutex;

const HOME: &str = "https://home.test";
const PASSWORD: &str = "not-a-real-password";
const TOKEN: &str = "not-a-real-token";

type Answer = (u16, Headers, &'static str);

/// What an address answers to these headers.
type Reply = Box<dyn Fn(&Headers) -> Answer + Sync>;

/// Address, headers.
type Sent = (String, Headers);

struct Table {
    answers: Vec<(&'static str, Reply)>,
    sent: Mutex<Vec<Sent>>,
}

impl Http for Table {
    fn send(&self, route: &Route, request: &Request<'_>) -> Result<Response, Trouble> {
        assert_eq!(Some(&route.origin), origin_of(request.url).as_ref());
        self.sent.lock().unwrap().push((request.url.to_string(), request.headers.clone()));
        let (_, answer) = self.answers.iter().find(|(url, _)| *url == request.url).expect("an address nobody named");
        let (status, headers, body) = answer(&request.headers);
        Ok(Response { is_from_elsewhere: false, status, headers, body: Box::new(body.as_bytes()) })
    }
}

fn header(name: &str, value: &str) -> (String, String) {
    (name.to_string(), value.to_string())
}

fn always(answer: Answer) -> Reply {
    Box::new(move |_| answer.clone())
}

fn moved(to: &str) -> Reply {
    always((307, vec![header("Location", to)], ""))
}

fn authorization(headers: &Headers) -> Option<&str> {
    headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("authorization")).map(|(_, value)| value.as_str())
}

/// Asks for a sign-in, then answers with an empty batch.
fn signed_in() -> Reply {
    Box::new(|headers| match authorization(headers) {
        None => (401, vec![header("WWW-Authenticate", "Basic realm=\"x\"")], ""),
        Some(_) => (200, vec![header("Content-Type", "application/vnd.git-lfs+json")], "{\"objects\":[]}"),
    })
}

/// A store that holds nothing: no test touches the person's.
#[derive(Debug)]
struct Empty;

impl CredentialStore for Empty {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }

    fn list(&self, _: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        Ok(Vec::new())
    }
}

fn test_git(home: &std::path::Path) -> Git {
    let home = home.to_string_lossy().into_owned();
    let git = Git::native([("HOME".to_string(), home), ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())]);
    git.set_credential_store(std::sync::Arc::new(Empty));
    git
}

struct Case {
    git: Git,
    folder: std::path::PathBuf,
    endpoint: Endpoint,
    table: Table,
}

impl Case {
    fn new(name: &str, answers: Vec<(&'static str, Reply)>) -> Case {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-secrets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        git2::Repository::init(&folder).unwrap();
        let endpoint = Endpoint {
            url: format!("{HOME}/r.git/info/lfs"),
            origin: HOME.to_string(),
            user_info: None,
            asked_by_repository: false,
            by_ssh: false,
        };
        Case { git: test_git(&folder), folder, endpoint, table: Table { answers, sent: Mutex::default() } }
    }

    /// Writes these settings and gives only this repository's own ones: nobody's personal ones.
    fn config(&self, extra: &[(&str, &str)]) -> impl Fn() -> anyhow::Result<git2::Config> + Sync + use<> {
        let file = self.folder.join(".git/config");
        let mut config = git2::Config::open(&file).unwrap();
        for (key, value) in extra {
            config.set_str(key, value).unwrap();
        }
        move || Ok(git2::Config::open(&file)?)
    }

    fn sign_in(&self) {
        self.git.set_session_credential(&self.endpoint.url, "ann", PASSWORD);
    }

    fn sent(&self) -> Vec<Sent> {
        self.table.sent.lock().unwrap().clone()
    }

    /// Nothing secret in a request to another server than ours.
    fn nothing_went_elsewhere(&self, secrets: &[&str]) {
        for (url, headers) in self.sent().iter().filter(|(url, _)| origin_of(url).as_deref() != Some(HOME)) {
            assert_eq!(authorization(headers), None, "{url}");
            let all = format!("{headers:?}");
            assert!(!secrets.iter().any(|secret| all.contains(secret)), "{url}: {all}");
        }
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

const BATCH: &str = "https://home.test/r.git/info/lfs/objects/batch";

fn action(href: &str, headers: Headers) -> Action {
    Action { href: href.to_string(), headers, until: None, authenticated: false }
}

fn text_of(failed: NoBatch) -> String {
    match failed {
        NoBatch::Failed(failed) => format!("{:#}", failed.error),
        NoBatch::Trouble(Trouble::Final(error)) => format!("{error:#}"),
        NoBatch::Trouble(other) => format!("{other:?}"),
    }
}

#[test]
fn a_saved_sign_in_is_sent_only_after_the_server_asked() {
    let case = Case::new("asked", vec![(BATCH, signed_in())]);
    case.sign_in();
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_ok());
    let sent = case.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(authorization(&sent[0].1), None);
    assert!(authorization(&sent[1].1).unwrap().starts_with("Basic "));
}

#[test]
fn a_redirect_to_another_server_takes_no_secret_along() {
    for target in ["https://other.test/b", "https://home.test:8443/b", "https://home.test.other.test/b"] {
        let answers =
            vec![(BATCH, moved(target)), (target, always((401, vec![header("WWW-Authenticate", "Basic")], "")))];
        let case = Case::new("moved", answers);
        case.sign_in();
        let config = case.config(&[("http.https://home.test/.extraHeader", &format!("X-Key: {TOKEN}"))]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let said = text_of(client.batch("{}").unwrap_err());
        assert!(said.contains("none was sent there"), "{said}");
        assert_eq!(case.sent().len(), 2, "{target}");
        assert!(format!("{:?}", case.sent()[0]).contains(TOKEN));
        case.nothing_went_elsewhere(&[PASSWORD, TOKEN]);
        // (the sign-in for our server was not refused by it, and is still offered there)
        assert_eq!(case.git.network().candidates(&case.endpoint.url, None).unwrap().len(), 1);
    }
}

#[test]
fn a_redirect_that_comes_back_brings_no_secret() {
    let there = "https://other.test/b";
    let back = "https://home.test/back";
    let answers = vec![(BATCH, moved(there)), (there, moved(back)), (back, signed_in())];
    let case = Case::new("back", answers);
    let config = case.config(&[("http.https://home.test/.extraHeader", &format!("Authorization: Bearer {TOKEN}"))]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_err());
    let sent = case.sent();
    assert_eq!(sent.len(), 3);
    assert!(authorization(&sent[0].1).is_some());
    assert_eq!(authorization(&sent[2].1), None);
}

#[test]
fn a_redirect_without_encryption_is_refused_by_name() {
    let case = Case::new("plain", vec![(BATCH, moved("http://home.test/b"))]);
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("without encryption"), "{said}");
    assert_eq!(case.sent().len(), 1);
}

#[test]
fn another_server_with_the_objects_gets_only_what_the_answer_gives_for_it() {
    let store = "https://store.test/o/1?signature=abc";
    let next = "https://third.test/o/1";
    let case = Case::new("store", vec![(BATCH, signed_in()), (store, moved(next)), (next, always((200, vec![], "x")))]);
    case.sign_in();
    let config = case.config(&[("http.https://home.test/.extraHeader", &format!("X-Key: {TOKEN}"))]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_ok());
    let given = action(store, vec![header("Authorization", "Bearer for-the-store")]);
    assert_eq!(client.object(&given, 0, 1).unwrap().status, 200);
    let sent = case.sent();
    let at = |url: &str| sent.iter().find(|(known, _)| known == url).unwrap().1.clone();
    assert_eq!(authorization(&at(store)), Some("Bearer for-the-store"));
    assert!(!format!("{:?}", at(store)).contains(TOKEN));
    assert_eq!(authorization(&at(next)), None);
}

#[test]
fn our_server_with_the_objects_gets_one_authorization() {
    let href = "https://home.test/o/1";
    let case = Case::new("same", vec![(BATCH, signed_in()), (href, always((200, vec![], "x")))]);
    case.sign_in();
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_ok());
    client.object(&action(href, vec![]), 0, 1).unwrap();
    client.object(&action(href, vec![header("authorization", "Bearer given")]), 0, 1).unwrap();
    let sent = case.sent();
    assert!(authorization(&sent[2].1).unwrap().starts_with("Basic "));
    let count = sent[3].1.iter().filter(|(name, _)| name.eq_ignore_ascii_case("authorization")).count();
    assert_eq!((count, authorization(&sent[3].1)), (1, Some("Bearer given")));
}

#[test]
fn a_message_that_repeats_a_secret_is_not_shown() {
    let echo = "{\"message\":\"bad header X-Key: not-a-real-token\"}";
    let case = Case::new("echo", vec![(BATCH, always((403, vec![], echo)))]);
    let config = case.config(&[("http.https://home.test/.extraHeader", &format!("X-Key: {TOKEN}"))]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("home.test") && !said.contains(TOKEN), "{said}");
}

#[test]
fn a_user_name_that_is_not_text_gets_nobodys_sign_in() {
    let mut case = Case::new("name", vec![(BATCH, signed_in())]);
    case.endpoint.user_info = Some("%ff".to_string());
    case.sign_in();
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("is not text"), "{said}");
    assert_eq!(case.sent().len(), 1);
}

#[test]
fn a_message_that_repeats_the_sign_in_is_not_shown() {
    // (`ann` and the password, as Basic has them)
    let echo = "{\"message\":\"bad: YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=\"}";
    let answer: Reply = Box::new(move |headers| match authorization(headers) {
        None => (401, vec![], ""),
        Some(sent) => {
            assert!(sent.ends_with("YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ="));
            (403, vec![], echo)
        }
    });
    let case = Case::new("encoded", vec![(BATCH, answer)]);
    case.sign_in();
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("home.test") && !said.contains("YW5u"), "{said}");
}

#[test]
fn an_address_with_two_readings_is_sent_nothing() {
    for bad in
        ["https://home.test?@other.test/o", "https://other.test\\@home.test/o", "https://home.test#@other.test/o"]
    {
        let case = Case::new("readings", vec![(BATCH, moved(bad))]);
        case.sign_in();
        let config = case.config(&[]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        assert!(client.batch("{}").is_err() && client.object(&action(bad, vec![]), 0, 1).is_err(), "{bad}");
        assert_eq!(case.sent().len(), 1, "{bad}");
    }
}

/// The words about one object, whether the server has some or not, and whether they repeat what it was sent.
#[test]
fn the_reason_for_one_object_is_ours_and_shows_no_secret() {
    use super::{fetch, pointer::Pointer, store::Store};
    let oid = "ab".repeat(32);
    for (code, ours) in
        [(404, "has not got it"), (403, "not let you read it"), (410, "removed"), (422, "size"), (500, "500")]
    {
        for (message, shown) in [("", false), ("ask Ann about it", true), ("bad X-Key: not-a-real-token", false)] {
            let body = format!(
                "{{\"objects\":[{{\"oid\":\"{oid}\",\"error\":{{\"code\":{code},\"message\":\"{message}\"}}}}]}}"
            );
            let kind = vec![header("Content-Type", "application/vnd.git-lfs+json")];
            let case = Case::new("reason", vec![(BATCH, always((200, kind, body.leak())))]);
            let config = case.config(&[("http.https://home.test/.extraHeader", &format!("X-Key: {TOKEN}"))]);
            let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
            let pointer = Pointer { oid: oid.clone(), size: 5, extended: false };
            let wanted = [fetch::Missing { pointer, path: "a.bin".to_string() }];
            let store = Store::of(&case.folder.join(".git"));
            let fetched = fetch::fetch(&client, &store, &wanted, None, 1, &crate::Cancel::new(), &|_, _| {}).unwrap();
            let (path, why) = &fetched.failed[0];
            assert!(path == "a.bin" && why.contains(ours) && !why.contains(TOKEN), "{code} {message}: {why}");
            assert_eq!(why.contains("Ann"), shown, "{code} {message}: {why}");
        }
    }
}

/// The question says that it is for large files, and who asks. Of an address in the repository's `.lfsconfig` it has the server
/// only, by the name that is connected to: no path and no user name, which are a stranger's words. The answer is found again.
#[test]
fn the_question_for_a_sign_in_says_who_asks() {
    use crate::network_error::LargeFiles;
    let url = "https://Home.test:443/type-your-password-here/r.git/info/lfs";
    let named = format!("[lfs]\n\turl = \"{}\"\n", url.replace("https://", "https://not-a-friend@"));
    for (remote, lfsconfig, wanted, shown) in [
        ("https://home.test/r.git", None, LargeFiles::Expected, "https://home.test/r.git/info/lfs"),
        ("ssh://git@home.test:2222/r.git", None, LargeFiles::OfAnSshRemote, "https://home.test/r.git/info/lfs"),
        ("https://remote.test/r.git", Some(named.as_bytes()), LargeFiles::AskedByTheRepository, HOME),
    ] {
        let batch = match wanted {
            LargeFiles::AskedByTheRepository => {
                "https://home.test/type-your-password-here/r.git/info/lfs/objects/batch"
            }
            _ => BATCH,
        };
        let mut case = Case::new("who-asks", vec![(batch, signed_in())]);
        let config = case.config(&[]);
        case.endpoint = super::endpoint::of(&config().unwrap(), lfsconfig, "origin", remote).unwrap();
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let NoBatch::Failed(failed) = client.batch("{}").unwrap_err() else { panic!("{remote}") };
        let asks = crate::needs_sign_in(&failed.error).unwrap();
        assert_eq!((asks.large_files, asks.host.as_str(), asks.url.as_str()), (Some(wanted), "home.test", shown));
        let is_a_strangers = wanted == LargeFiles::AskedByTheRepository;
        let said = asks.to_string();
        assert!(said.contains("large files") && said.contains("home.test"), "{said}");
        assert_eq!(said.contains(".lfsconfig"), is_a_strangers, "{said}");
        assert_eq!(said.contains("SSH key"), wanted == LargeFiles::OfAnSshRemote, "{said}");
        assert!(!format!("{said} {asks:?}").contains("not-a-friend"), "{asks:?}");
        assert!(!format!("{said} {asks:?}").contains("type-your-password"), "{asks:?}");
        assert!(asks.username.is_none() && !asks.username_locked);
        case.git.set_session_credential(&asks.url, "ann", PASSWORD);
        assert!(client.batch("{}").is_ok(), "{remote}");
    }
}

/// A long message is cut after the look for a secret, not in the middle of one before it.
#[test]
fn no_part_of_a_secret_is_shown_where_a_message_is_cut() {
    let body = |before: usize| format!("{{\"message\":\"{}{TOKEN}\"}}", "x".repeat(before)).leak() as &'static str;
    for before in [900, 1005, 1010, 1015, 1020] {
        let case = Case::new("cut", vec![(BATCH, always((403, vec![], body(before))))]);
        let config = case.config(&[("http.https://home.test/.extraHeader", &format!("X-Key: {TOKEN}"))]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let said = text_of(client.batch("{}").unwrap_err());
        assert!(!said.contains("not-"), "{before}: {said}");
    }
}

/// Certificate checks turned off for one server: it is asked nothing, whether it has the batch, the redirect or the object.
#[test]
fn the_settings_of_each_server_count_not_only_those_of_the_first() {
    let there = "https://other.test/b";
    let off = ("http.https://other.test/.sslVerify", "false");
    let case = Case::new("each-server", vec![(BATCH, moved(there))]);
    let config = case.config(&[off]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("http.sslVerify"), "{said}");
    assert_eq!(case.sent().len(), 1);

    let case = Case::new("each-store", vec![(BATCH, signed_in())]);
    case.sign_in();
    let config = case.config(&[off]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_ok());
    let before = case.sent().len();
    let Err(Trouble::Final(error)) = client.object(&action(there, vec![]), 0, 1) else { panic!("it was asked") };
    assert!(format!("{error:#}").contains("http.sslVerify"), "{error:#}");
    assert_eq!(case.sent().len(), before);
}
