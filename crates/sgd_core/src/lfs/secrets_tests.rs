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
        Ok(Response { is_from_elsewhere: false, kept_back: None, status, headers, body: Box::new(body.as_bytes()) })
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

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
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
            ssh: None,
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

/// `http.followRedirects` counts for the large files too, by the address that is asked at that moment, and no server is asked
/// whose key `http.pinnedPubkey` pins. (git-lfs follows a redirect all the same.)
#[test]
fn what_a_person_allows_no_server_holds_for_the_large_files() {
    let (object, next) = ("https://home.test/o/1?signature=abc", "https://home.test/p/1");
    let refusal = |setting: &str, sent: usize| {
        let case = Case::new(
            "allows-no-server",
            vec![(BATCH, moved(next)), (object, moved(next)), (next, always((200, vec![], "x")))],
        );
        let (key, value) = setting.split_once(" = ").unwrap();
        let config = case.config(&[(key, value)]);
        let said = match Client::new(&case.git, &config, "origin", &case.endpoint, &case.table) {
            Err(error) => format!("{error:#}"),
            Ok(client) if key.contains("/o/") || key.contains("store") => {
                let href = if key.contains("store") { "https://store.test/o/1" } else { object };
                match client.object(&action(href, vec![]), 0, 1) {
                    Err(Trouble::Final(error)) => format!("{error:#}"),
                    Err(other) => panic!("{setting}: {other:?}"),
                    Ok(_) => panic!("{setting}: the object came"),
                }
            }
            Ok(client) => text_of(client.batch("{}").unwrap_err()),
        };
        assert!(said.contains(key) && !said.contains("signature"), "{setting}: {said}");
        assert_eq!(case.sent().len(), sent, "{setting}");
        said
    };
    for setting in ["http.followRedirects = false", "http.https://home.test/.followRedirects = 0"] {
        assert!(refusal(setting, 1).contains("home.test redirected the request"), "{setting}");
    }
    refusal("http.https://home.test/o/.followRedirects = false", 1);
    refusal("http.followRedirects = perhaps", 0);
    // (a pin for any address of a server is one for the server)
    for pin in [
        "http",
        "http.https://home.test/r.git",
        "http.https://home.test/another/path/",
        "http.https://HOME.test:443/",
        "http.https://*.test/x",
        "http.https://store.test/",
        "http.https://store.test/another/path/",
    ] {
        refusal(&format!("{pin}.pinnedPubkey = sha256//x"), 0);
    }
}

/// A server that a redirect or an answer leads to is not asked either when a pin is for any address of it. A pin for another
/// server, another port or another scheme is no reason to refuse.
#[test]
fn a_pinned_key_counts_for_the_whole_server_and_for_no_other() {
    let there = "https://store.test:8443/b";
    for (pin, reaches) in [
        ("https://store.test:8443/another/path/", false),
        ("https://*.test:8443/", false),
        ("https://ann@store.test:8443/x", false),
        ("https://store.test/", true),
        ("http://store.test:8443/", true),
        ("https://other.test:8443/", true),
        ("https://home.test:8443/", true),
        ("https://a.store.test:8443/", true),
    ] {
        let case = Case::new("pin-of-server", vec![(BATCH, moved(there)), (there, signed_in())]);
        let config = case.config(&[(&format!("http.{pin}.pinnedPubkey"), "sha256//x")]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let said = text_of(client.batch("{}").unwrap_err());
        assert_eq!(said.contains("pinnedPubkey allows only a server with"), !reaches, "{pin}: {said}");
        assert_eq!(case.sent().len(), if reaches { 2 } else { 1 }, "{pin}");
        let object = client.object(&action(there, vec![]), 0, 1);
        assert_eq!(object.is_ok(), reaches, "{pin}");
        assert_eq!(case.sent().len(), if reaches { 3 } else { 1 }, "{pin}");
    }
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
        [(404, "does not have it"), (403, "not let you read it"), (410, "removed"), (422, "size"), (500, "500")]
    {
        for (message, shown) in
            [("", false), ("ask Ann about it", true), ("bad X-Key: not-a-real-token", false), ("Not Found.", false)]
        {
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
            // the usual words of a 404 say what ours say
            assert_eq!(why.contains("its answer"), shown || (code != 404 && message == "Not Found."), "{code}: {why}");
        }
    }
}

/// The person set a header for the server that has the objects. It is not sent there, and where that server turns us away,
/// the message says so. A header for every server, or another answer, is no reason to speak of it.
#[test]
fn a_header_that_was_kept_back_is_named_where_the_server_turns_us_away() {
    use super::{fetch, pointer::Pointer, store::Store};
    let (href, note) = ("https://store.test/o/1?signature=abc", "you set for store.test");
    let oid = "ab".repeat(32);
    let value = format!("X-Key: {TOKEN}");
    for (setting, status, noted) in [
        ("http.https://store.test/.extraHeader", 401, true),
        ("http.https://store.test/.extraHeader", 403, true),
        ("http.https://store.test/.extraHeader", 404, false),
        ("http.extraHeader", 403, false),
        ("http.https://home.test/.extraHeader", 403, false),
    ] {
        let body = format!(
            "{{\"objects\":[{{\"oid\":\"{oid}\",\"size\":5,\"actions\":{{\"download\":{{\"href\":\"{href}\"}}}}}}]}}"
        );
        let kind = vec![header("Content-Type", "application/vnd.git-lfs+json")];
        let answers = vec![(BATCH, always((200, kind, body.leak()))), (href, always((status, vec![], "")))];
        let case = Case::new("kept-back", answers);
        let config = case.config(&[(setting, &value)]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let wanted = [fetch::Missing {
            pointer: Pointer { oid: oid.clone(), size: 5, extended: false },
            path: "a.bin".to_string(),
        }];
        let store = Store::of(&case.folder.join(".git"));
        let fetched = fetch::fetch(&client, &store, &wanted, None, 1, &crate::Cancel::new(), &|_, _| {}).unwrap();
        let why = &fetched.failed[0].1;
        assert_eq!(why.contains(note), noted, "{setting} {status}: {why}");
        assert!(why.contains(&status.to_string()) && !why.contains(TOKEN) && !why.contains("X-Key"), "{why}");
        case.nothing_went_elsewhere(&[TOKEN]);
    }
    for status in [401, 403] {
        let case = Case::new(
            "kept-back",
            vec![(BATCH, moved("https://store.test/b")), ("https://store.test/b", always((status, vec![], "")))],
        );
        let config = case.config(&[("http.https://store.test/.extraHeader", &value)]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let said = text_of(client.batch("{}").unwrap_err());
        assert!(said.contains(note) && !said.contains(TOKEN), "{status}: {said}");
        case.nothing_went_elsewhere(&[TOKEN]);
    }
}

/// The sign-in that is there is not sent to a server that could not use it, and the person is not asked for another.
#[test]
fn a_server_that_wants_a_windows_account_is_refused_by_name() {
    let ask = |ways: &[&str]| -> Reply {
        always((401, ways.iter().map(|way| header("WWW-Authenticate", way)).collect(), ""))
    };
    for ways in [&["NTLM"][..], &["Negotiate"], &["Negotiate", "NTLM"]] {
        let case = Case::new("windows", vec![(BATCH, ask(ways))]);
        case.sign_in();
        let config = case.config(&[]);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let said = text_of(client.batch("{}").unwrap_err());
        assert!(said.contains("home.test") && said.contains("Windows account"), "{ways:?}: {said}");
        assert_eq!((case.sent().len(), authorization(&case.sent()[0].1)), (1, None), "{ways:?}");
    }
    // (one that takes a password too gets it)
    let case = Case::new("windows", vec![(BATCH, ask(&["NTLM", "Basic realm=\"x\""]))]);
    case.sign_in();
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_err());
    assert!(authorization(&case.sent()[1].1).is_some());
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
        assert_eq!(said.contains("neither the remote nor your own settings name"), is_a_strangers, "{said}");
        assert_eq!(said.contains("SSH key"), wanted == LargeFiles::OfAnSshRemote, "{said}");
        assert!(!format!("{said} {asks:?}").contains("not-a-friend"), "{asks:?}");
        assert!(!format!("{said} {asks:?}").contains("type-your-password"), "{asks:?}");
        assert!(asks.username.is_none() && !asks.username_locked);
        case.git.set_session_credential(&asks.url, "ann", PASSWORD);
        assert!(client.batch("{}").is_ok(), "{remote}");
    }
}

/// Sign-ins that are saved, by the name of their service.
#[derive(Debug)]
struct Saved(&'static [&'static str]);

impl CredentialStore for Saved {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        let one = || StoredCredential { username: "ann".to_string(), secret: PASSWORD.to_string() };
        Ok(self.0.contains(&service).then(one))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let fitting = self.0.iter().filter(|name| name.starts_with(prefix));
        Ok(fitting.map(|name| (name.to_string(), "ann".to_string())).collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        Ok(self.find(service)?.filter(|found| found.username == username))
    }
}

/// A saved sign-in goes to a server that the repository's `.lfsconfig` names only where it was saved for that very origin:
/// not from HTTPS to HTTP, not to another port, and not to another host.
#[test]
fn a_saved_sign_in_goes_to_a_server_of_the_repository_only_at_its_own_origin() {
    for (saved, remote, batch, sent) in [
        (&["https://home.test"][..], "https://remote.test/r.git", "https://home.test/r/objects/batch", true),
        (&["https://ann@home.test"], "https://remote.test/r.git", "https://home.test/r/objects/batch", true),
        (
            &["https://home.test", "https://ann@home.test"],
            "http://remote.test/r.git",
            "http://home.test/r/objects/batch",
            false,
        ),
        (
            &["http://home.test", "http://ann@home.test"],
            "https://remote.test/r.git",
            "https://home.test/r/objects/batch",
            false,
        ),
        (
            &["https://home.test", "https://ann@home.test"],
            "https://remote.test/r.git",
            "https://home.test:8443/r/objects/batch",
            false,
        ),
        (
            &["https://remote.test", "https://ann@remote.test"],
            "https://remote.test/r.git",
            "https://home.test/r/objects/batch",
            false,
        ),
    ] {
        let mut case = Case::new("own-origin", vec![(batch, signed_in())]);
        case.git.set_credential_store(std::sync::Arc::new(Saved(saved)));
        let config = case.config(&[]);
        let file = format!("[lfs]\n\turl = {}\n", batch.strip_suffix("/objects/batch").unwrap());
        case.endpoint = super::endpoint::of(&config().unwrap(), Some(file.as_bytes()), "origin", remote).unwrap();
        assert!(case.endpoint.asked_by_repository);
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let answer = client.batch("{}");
        assert_eq!(answer.is_ok(), sent, "{saved:?} {batch}");
        assert_eq!(case.sent().iter().any(|(_, headers)| authorization(headers).is_some()), sent, "{saved:?} {batch}");
        if let Err(NoBatch::Failed(failed)) = answer {
            assert!(crate::needs_sign_in(&failed.error).is_some(), "{batch}");
        }
    }
}

/// A header for every server is not for one that only the repository's `.lfsconfig` leads to: it goes there when the person set it
/// for that server, when an own setting names that server, or when it is the remote's. Where it was kept back, the
/// messages say so and name the setting, and show neither the header's name nor its value.
#[test]
fn a_header_for_every_server_does_not_go_to_one_that_only_the_repository_names() {
    use super::{fetch, pointer::Pointer, store::Store};
    let (remote, home) = ("https://remote.test/r.git", "https://home.test/r.git");
    let named = "http.https://home.test/.extraHeader";
    let wide = "http.https://*.test/.extraHeader";
    let general = "http.extraHeader";
    let (lfs_url, own_lfs_url) = (format!("{HOME}/r.git/info/lfs"), format!("{HOME}/own"));
    let own_batch = "https://home.test/own/objects/batch";
    let key = format!("X-Key: {TOKEN}");
    let bearer = format!("Authorization: Bearer {TOKEN}");
    let none: Vec<(&str, &str)> = Vec::new();
    // the remote, the settings, where it is asked, how many of the headers go, whether some were kept back
    for (at, settings, asked, sent, kept) in [
        (remote, vec![(general, key.as_str())], BATCH, 0, true),
        (remote, vec![(general, bearer.as_str())], BATCH, 0, true),
        (remote, vec![(named, key.as_str())], BATCH, 1, false),
        (remote, vec![(wide, key.as_str())], BATCH, 1, false),
        (remote, vec![(general, bearer.as_str()), (named, key.as_str())], BATCH, 1, true),
        (remote, vec![(general, key.as_str()), (named, "")], BATCH, 0, false),
        (remote, vec![("lfs.url", own_lfs_url.as_str()), (general, key.as_str())], own_batch, 1, false),
        (remote, vec![("remote.origin.lfsurl", own_lfs_url.as_str()), (general, key.as_str())], BATCH, 1, false),
        ("https://home.test/other.git", vec![(general, key.as_str())], BATCH, 1, false),
        ("ssh://git@home.test:2222/other.git", vec![(general, key.as_str())], BATCH, 1, false),
        (remote, none, BATCH, 0, false),
    ] {
        for status in [401, 403, 404, 500] {
            let mut case = Case::new("every-server", vec![(asked, always((status, vec![], "")))]);
            let config = case.config(&settings);
            let file = format!("[lfs]\n\turl = {lfs_url}\n");
            case.endpoint = super::endpoint::of(&config().unwrap(), Some(file.as_bytes()), "origin", at).unwrap();
            let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
            let said = text_of(client.batch("{}").unwrap_err());
            let what = format!("{at} {:?} {status}: {said}", settings.iter().map(|(name, _)| name).collect::<Vec<_>>());
            let headers: Vec<_> = case.sent().into_iter().flat_map(|(_, headers)| headers).collect();
            assert_eq!(headers.iter().filter(|(_, value)| value.contains(TOKEN)).count(), sent, "{what}");
            assert_eq!(said.contains(named), kept && status != 500, "{what}");
            assert!(!said.contains(TOKEN) && !said.contains("X-Key") && !said.contains("Bearer"), "{what}");
        }
    }
    // the same for an object that this server has, in an answer of its own and in one to the batch
    let oid = "ab".repeat(32);
    let object = "https://home.test/o/1";
    for (code, body) in [
        (
            404,
            format!(
                "{{\"objects\":[{{\"oid\":\"{oid}\",\"size\":5,\"actions\":{{\"download\":{{\"href\":\"{object}\"}}}}}}]}}"
            ),
        ),
        (
            0,
            format!("{{\"objects\":[{{\"oid\":\"{oid}\",\"size\":5,\"error\":{{\"code\":404,\"message\":\"no\"}}}}]}}"),
        ),
    ] {
        let kind = vec![header("Content-Type", "application/vnd.git-lfs+json")];
        let answers = vec![(BATCH, always((200, kind, body.leak()))), (object, always((404, vec![], "")))];
        let mut case = Case::new("every-server", answers);
        let config = case.config(&[(general, &key)]);
        let file = format!("[lfs]\n\turl = {home}/info/lfs\n");
        case.endpoint = super::endpoint::of(&config().unwrap(), Some(file.as_bytes()), "origin", remote).unwrap();
        let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
        let wanted = [fetch::Missing {
            pointer: Pointer { oid: oid.clone(), size: 5, extended: false },
            path: "a.bin".to_string(),
        }];
        let store = Store::of(&case.folder.join(".git"));
        let fetched = fetch::fetch(&client, &store, &wanted, None, 1, &crate::Cancel::new(), &|_, _| {}).unwrap();
        let why = &fetched.failed[0].1;
        assert!(why.contains(named) && !why.contains(TOKEN) && !why.contains("X-Key"), "{code}: {why}");
        assert!(!format!("{:?}", case.sent()).contains(TOKEN), "{code}");
    }
}

/// A client certificate is refused for every server, also one that `.lfsconfig` names, before anything is sent.
#[test]
fn a_certificate_of_the_person_is_shown_to_no_server() {
    for key in ["http.sslCert", "http.sslKey", "http.https://home.test/.sslCert"] {
        let mut case = Case::new("certificate", vec![]);
        let config = case.config(&[(key, "/made-up.pem")]);
        case.endpoint.asked_by_repository = true;
        let error = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).map(|_| ()).unwrap_err();
        assert!(crate::network_refused(&error).unwrap().setting.starts_with("http.ssl"), "{error:#}");
        assert!(case.sent().is_empty());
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

/// The answer of a server over SSH: `HOME` with this header, or with the next one of the list.
fn over_ssh(endpoint: &Endpoint, tokens: &'static [&'static str]) -> super::ssh_sign_in::Reached {
    use super::ssh_sign_in::{Ask, Given, SignIns, Went};
    let endpoint = Endpoint { ssh: Some("ssh://ann@home.test/r.git".to_string()), ..endpoint.clone() };
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let ask = move |_: String| -> Ask {
        Box::new(move |_| {
            let at = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let headers = vec![header("Authorization", &format!("RemoteAuth {}", tokens[at]))];
            Ok(Went::Given(Given::new(&format!("{HOME}/given"), headers, None)))
        })
    };
    SignIns::default().reached(endpoint, super::batch::Way::Down, ask).unwrap()
}

const GIVEN: &str = "https://home.test/given/objects/batch";

/// Takes the sign-in that ends with `token`.
fn takes(token: &'static str) -> Reply {
    Box::new(move |headers| match authorization(headers) {
        Some(value) if value.ends_with(token) => {
            (200, vec![header("Content-Type", "application/vnd.git-lfs+json")], "{\"objects\":[]}")
        }
        _ => (401, vec![header("WWW-Authenticate", "Basic realm=\"x\"")], ""),
    })
}

/// What a server gave over SSH goes to that server alone, and nothing of the person's goes with it.
#[test]
fn a_sign_in_from_ssh_goes_to_its_server_and_alone() {
    const THERE: &str = "https://there.test/x";
    let answers = vec![
        (GIVEN, takes(TOKEN)),
        ("https://home.test/o/1", moved(THERE)),
        ("https://home.test/o/2", always((200, vec![], "x"))),
        (THERE, always((200, vec![], "x"))),
    ];
    let case = Case::new("ssh", answers);
    case.git.set_session_credential(&case.endpoint.url, "ann", PASSWORD);
    let key = format!("http.{HOME}/.extraHeader");
    let config = case.config(&[(key.as_str(), "X-Own: not-a-real-key"), ("http.extraHeader", "X-All: not-a-real-key")]);
    let reached = over_ssh(&case.endpoint, &[TOKEN]);
    let client = Client::new(&case.git, &config, "origin", &reached.endpoint, &case.table).unwrap().signed_in(&reached);
    assert!(client.batch("{}").is_ok());
    for href in ["https://home.test/o/1", "https://home.test/o/2", THERE] {
        client.object(&action(href, vec![]), 0, 1).unwrap();
    }
    client.object(&action("https://home.test/o/2", vec![header("authorization", "Its own")]), 0, 1).unwrap();
    let sent: Vec<(String, Option<String>)> =
        case.sent().iter().map(|(url, headers)| (url.clone(), authorization(headers).map(String::from))).collect();
    let given = Some(format!("RemoteAuth {TOKEN}"));
    let of = |url: &str, value: &Option<String>| (url.to_string(), value.clone());
    let wanted = [
        of(GIVEN, &given),
        of("https://home.test/o/1", &given),
        of(THERE, &None),
        of("https://home.test/o/2", &given),
        of(THERE, &None),
        of("https://home.test/o/2", &Some("Its own".to_string())),
    ];
    assert_eq!(sent, wanted);
    let all = format!("{:?}", case.sent());
    assert!(!all.contains("not-a-real-key") && !all.contains(PASSWORD), "{all}");
    case.nothing_went_elsewhere(&[TOKEN]);
}

/// One that the server does not take any more is replaced once; the person is not asked for a password then.
#[test]
fn a_sign_in_from_ssh_that_is_refused_is_renewed_once() {
    let case = Case::new("ssh-again", vec![(GIVEN, takes("second-token"))]);
    let config = case.config(&[]);
    let asks = |tokens: &'static [&'static str]| {
        let reached = over_ssh(&case.endpoint, tokens);
        let client = Client::new(&case.git, &config, "origin", &reached.endpoint, &case.table).unwrap();
        client.signed_in(&reached).batch("{}").map(|_| ()).map_err(|failed| match failed {
            NoBatch::Failed(failed) => {
                assert!(crate::needs_sign_in(&failed.error).is_none());
                format!("{:#}", failed.error)
            }
            NoBatch::Trouble(trouble) => panic!("{trouble:?}"),
        })
    };
    asks(&["first-token", "second-token"]).unwrap();
    assert_eq!(case.sent().len(), 2);
    let said = asks(&["first-token", "third-token"]).unwrap_err();
    assert!(said.contains("gave over SSH") && !said.contains("-token"), "{said}");
    assert_eq!(case.sent().len(), 4);
}

/// The message of a server that repeats what it gave over SSH is left out, and so is a way without encryption.
#[test]
fn a_sign_in_from_ssh_is_in_no_message() {
    const REPEATS: &str = "{\"message\":\"no such token: not-a-real-token\"}";
    let case = Case::new("ssh-said", vec![(GIVEN, always((403, vec![], REPEATS)))]);
    let config = case.config(&[]);
    let reached = over_ssh(&case.endpoint, &[TOKEN]);
    let client = Client::new(&case.git, &config, "origin", &reached.endpoint, &case.table).unwrap().signed_in(&reached);
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("home.test") && !said.contains(TOKEN), "{said}");

    let case = Case::new("ssh-plain", vec![(GIVEN, moved("http://home.test/given/objects/batch"))]);
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &reached.endpoint, &case.table).unwrap().signed_in(&reached);
    let said = text_of(client.batch("{}").unwrap_err());
    assert!(said.contains("without encryption") && !said.contains(TOKEN), "{said}");
    assert_eq!(case.sent().len(), 1);
}

/// A store that nobody may look into any more.
#[derive(Debug)]
struct Closed;

impl CredentialStore for Closed {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        panic!("the store was asked again")
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        panic!("the store was asked again")
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        panic!("the store was asked again")
    }
}

const AS_BASIC: &str = "Basic YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=";

/// What the first client of an upload signed in with, and nobody can be asked for it again.
fn asked_first(case: &Case, config: Settings<'_>) -> SignedIn {
    case.git.set_credential_store(std::sync::Arc::new(Saved(&["https://home.test"])));
    let client = Client::new(&case.git, config, "origin", &case.endpoint, &case.table).unwrap().that_sends();
    assert!(client.batch("{}").is_ok());
    case.git.set_credential_store(std::sync::Arc::new(Closed));
    case.table.sent.lock().unwrap().clear();
    client.signed_in_with()
}

/// The addresses that an answer can name, and what each of them gets.
#[test]
fn the_client_that_sends_has_the_sign_in_of_the_one_that_asked_and_only_for_that_server() {
    use super::pointer::Pointer;
    const HERE: &str = "https://home.test/up/1";
    const AWAY: &str = "https://home.test/away";
    const PORT: &str = "https://home.test:8443/up/1";
    const STORE: &str = "https://store.test/up/1";
    let done = || always((200, vec![], ""));
    let answers = vec![(BATCH, signed_in()), (HERE, done()), (AWAY, moved(STORE)), (PORT, done()), (STORE, done())];
    let case = Case::new("goes-on", answers);
    let config = case.config(&[]);
    let first = asked_first(&case, &config);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let client = client.that_sends().goes_on_from(first);
    let object = Pointer { oid: "ab".repeat(32), size: 0, extended: false };
    let given = || vec![header("authorization", "Bearer given")];
    let theirs = |href| Action { authenticated: true, ..action(href, vec![]) };
    for (action, wanted) in [
        (action(HERE, vec![]), &[Some(AS_BASIC)][..]),
        // what the answer says about it goes first
        (action(HERE, given()), &[Some("Bearer given")]),
        (theirs(HERE), &[None]),
        // other servers, one of them after a redirect
        (action(PORT, vec![]), &[None]),
        (action(STORE, vec![]), &[None]),
        (action(STORE, given()), &[Some("Bearer given")]),
        (action(AWAY, vec![]), &[Some(AS_BASIC), None]),
    ] {
        for way in ["put", "verify", "object"] {
            let answer = match way {
                "put" => client.put(&action, 0, &|| Ok(Box::new(std::io::empty()))),
                "verify" => client.verify(&action, &object),
                _ => client.object(&action, 0, 1),
            };
            assert_eq!(answer.unwrap().status, 200, "{way} {}", action.href);
            let sent = std::mem::take(&mut *case.table.sent.lock().unwrap());
            let sent: Vec<_> = sent.iter().map(|(_, headers)| authorization(headers)).collect();
            assert_eq!(sent, wanted, "{way} {}, authenticated: {}", action.href, action.authenticated);
        }
    }
    // (the next question goes with it at once)
    assert!(client.batch("{}").is_ok());
    assert_eq!(case.sent().iter().map(|(_, headers)| authorization(headers)).collect::<Vec<_>>(), [Some(AS_BASIC)]);
}

#[test]
fn what_one_server_accepted_is_nothing_to_the_client_of_another() {
    let other = "https://home.test:8443/r.git/info/lfs/objects/batch";
    let (here, there) = ("https://home.test/up/1", "https://home.test:8443/up/1");
    let refuses = || always((403, vec![], ""));
    let answers = vec![(BATCH, signed_in()), (other, refuses()), (here, refuses()), (there, refuses())];
    let mut case = Case::new("goes-on-elsewhere", answers);
    let config = case.config(&[]);
    let first = asked_first(&case, &config);
    case.endpoint.url = "https://home.test:8443/r.git/info/lfs".to_string();
    case.endpoint.origin = "https://home.test:8443".to_string();
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let client = client.that_sends().goes_on_from(first);
    assert!(client.batch("{}").is_err());
    for href in [here, there] {
        client.put(&action(href, vec![]), 0, &|| Ok(Box::new(std::io::empty()))).unwrap();
    }
    let sent = case.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|(_, headers)| authorization(headers).is_none()), "{sent:?}");
}

/// The server took the sign-in for the question and does not take it for the content. That is said; nothing else is tried,
/// neither there nor in the store, and the sign-in still counts for the questions.
#[test]
fn a_sign_in_that_is_refused_for_the_content_is_named_and_not_shown() {
    let up = "https://home.test/up/1";
    let echo = "{\"message\":\"bad: YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=\"}";
    let refuses = always((401, vec![header("WWW-Authenticate", "Basic realm=\"x\"")], echo));
    let case = Case::new("goes-on-refused", vec![(BATCH, signed_in()), (up, refuses)]);
    let config = case.config(&[]);
    let first = asked_first(&case, &config);
    let shown = format!("{first:?}");
    assert!(!shown.contains("ann") && !shown.contains(PASSWORD), "{shown}");
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let client = client.that_sends().goes_on_from(first);
    let answer = client.put(&action(up, vec![]), 0, &|| Ok(Box::new(std::io::empty()))).unwrap();
    let said = with_note("HTTP 401", &answer);
    assert_eq!((answer.status, said.as_str()), (401, "HTTP 401; it did not accept the sign-in that it was sent"));
    assert_eq!(case.sent().len(), 1);
    // (a server that repeats what it was sent, in its answer about one object)
    let reason = client.reason(403, "bad: YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=".to_string());
    assert!(!reason.contains("YW5u"), "{reason}");
    assert!(client.batch("{}").is_ok());
}

/// The question needed no sign-in, and the address of the content asks for one. Only our server at its own address is meant,
/// and only where nothing was sent there.
#[test]
fn a_server_that_asks_for_a_sign_in_only_at_the_content_is_named() {
    const HERE: &str = "https://home.test/up/1";
    const PORT: &str = "https://home.test:8443/up/1";
    const AWAY: &str = "https://home.test/away";
    let asks = || always((401, vec![header("WWW-Authenticate", "Basic realm=\"x\"")], ""));
    let empty = (200, vec![header("Content-Type", "application/vnd.git-lfs+json")], "{\"objects\":[]}");
    let case =
        Case::new("only-there", vec![(BATCH, always(empty)), (HERE, asks()), (PORT, asks()), (AWAY, moved(PORT))]);
    case.git.set_credential_store(std::sync::Arc::new(Closed));
    let config = case.config(&[]);
    let client = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    assert!(client.batch("{}").is_ok());
    let first = client.signed_in_with();
    let next = Client::new(&case.git, &config, "origin", &case.endpoint, &case.table).unwrap();
    let next = next.that_sends().goes_on_from(first);
    let own = || vec![header("X-Key", "given")];
    for (action, is_named) in [
        (action(HERE, vec![]), true),
        (action(HERE, own()), false),
        (action(PORT, vec![]), false),
        (action(AWAY, vec![]), false),
    ] {
        case.table.sent.lock().unwrap().clear();
        let down = client.object(&action, 0, 1).unwrap();
        let up = next.put(&action, 0, &|| Ok(Box::new(std::io::empty()))).unwrap();
        for answer in [down, up] {
            let said = with_note("HTTP 401", &answer);
            assert_eq!(said.contains("asks for a sign-in at the address of the content itself"), is_named, "{said}");
            assert!(is_named || said == "HTTP 401", "{said}");
        }
        assert!(case.sent().iter().all(|(_, headers)| authorization(headers).is_none()));
    }
}

/// The server's own sign-in over SSH counts, also for the client that goes on.
#[test]
fn a_sign_in_over_ssh_comes_before_the_one_that_was_accepted() {
    let up = "https://home.test/up/1";
    let case = Case::new("goes-on-ssh", vec![(BATCH, signed_in()), (up, always((200, vec![], "")))]);
    let config = case.config(&[]);
    let first = asked_first(&case, &config);
    let (reached, given) = (over_ssh(&case.endpoint, &[TOKEN]), format!("RemoteAuth {TOKEN}"));
    let client = Client::new(&case.git, &config, "origin", &reached.endpoint, &case.table).unwrap();
    let client = client.that_sends().signed_in(&reached).goes_on_from(first);
    client.put(&action(up, vec![]), 0, &|| Ok(Box::new(std::io::empty()))).unwrap();
    let sent = case.sent();
    assert_eq!((sent.len(), authorization(&sent[0].1)), (1, Some(given.as_str())));
}
