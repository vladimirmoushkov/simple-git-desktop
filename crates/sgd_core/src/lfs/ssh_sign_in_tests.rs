use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const ADDRESS: &str = "ssh://ann@h.test/o/r.git";
const TOKEN: &str = "made-up-token-of-the-server";

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn reading(text: &str) -> String {
    match read(text.as_bytes(), now()) {
        Ok(Went::Given(given)) => {
            let names: Vec<&str> = given.headers.iter().map(|(name, _)| name.as_str()).collect();
            let ends = given.until.map(|until| until.duration_since(now()).unwrap().as_secs());
            format!("{} at {} {names:?} {ends:?}", given.url, given.origin)
        }
        Ok(Went::NoCommand) => "no command".to_string(),
        Ok(Went::Not(why)) => format!("not: {why}"),
        Err(NotUsed::WithoutEncryption) => "without encryption".to_string(),
        Err(NotUsed::Because(what)) => what.to_string(),
    }
}

/// What a server prints is a stranger's text, and as good as a password.
#[test]
fn an_answer_over_ssh_is_used_whole_or_not_at_all() {
    let long = format!(r#"{{"href":"https://l.test/x","header":{{"Authorization":"{}"}}}}"#, "x".repeat(20_000));
    let no_sign_in = "answered with something that is no sign-in";
    let no_header = "gave a header that can't be sent";
    let no_address = "gave an address that can't be used";
    for (text, wanted) in [
        (
            r#"{"href":"https://l.test/x/","header":{"Authorization":"RemoteAuth t"},"expires_in":600}"#,
            r#"https://l.test/x at https://l.test ["Authorization"] Some(600)"#,
        ),
        (
            "\n{\"href\":\"https://l.test:8443/x\",\"header\":{\"X-Key\":\"t\"}}\r\n",
            r#"https://l.test:8443/x at https://l.test:8443 ["X-Key"] None"#,
        ),
        (r#"{"href":"https://l.test/x"}"#, "https://l.test/x at https://l.test [] None"),
        ("", "no command"),
        (" \n", "no command"),
        ("{}", "no command"),
        (r#"{"href":"","header":{"Authorization":"t"}}"#, "no command"),
        ("Welcome to the server", no_sign_in),
        ("[]", no_sign_in),
        (r#"{"href":7}"#, no_sign_in),
        (r#"{"href":"https://l.test/x"} and more"#, no_sign_in),
        (r#"{"href":"http://l.test/x"}"#, "without encryption"),
        (r#"{"href":"HTTP://l.test/x"}"#, "without encryption"),
        (r#"{"href":"ftp://l.test/x"}"#, no_address),
        (r#"{"href":"file:///x"}"#, no_address),
        (r#"{"href":"/x"}"#, no_address),
        (r#"{"href":"https://ann:t@l.test/x"}"#, no_address),
        (r#"{"href":"https://l.test/x?t=1"}"#, no_address),
        (r#"{"href":"https://l.test/x\r\nHost: other.test"}"#, no_address),
        (r#"{"href":"https://l.test/x","header":{"A":"b\r\nC: d"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"A":"b\u0000"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"A: b\r\nC":"d"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"":"d"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"A":7}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":["A"]}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"Authorization":"t","Host":"other.test"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"content-length":"1"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"Transfer-Encoding":"chunked"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"Connection":"close"}}"#, no_header),
        (r#"{"href":"https://l.test/x","header":{"Upgrade":"x"}}"#, no_header),
        (long.as_str(), no_header),
        (
            r#"{"href":"https://l.test/x","expires_at":"2016-11-10T15:29:07Z"}"#,
            "gave one that has already run out. Check the date and the time of this computer",
        ),
    ] {
        assert_eq!(reading(text), wanted, "{text}");
    }
}

/// The path is one word for the server's shell, whatever is in it.
#[test]
fn the_command_for_the_server_is_one_word_of_ours_the_path_and_the_direction() {
    let of = |path: &str, way| command(path.as_bytes(), way).map(|command| command.into_string().unwrap());
    assert_eq!(of("/o/r.git", Way::Up).unwrap(), "git-lfs-authenticate /o/r.git upload");
    assert_eq!(of("o/r.git", Way::Down).unwrap(), "git-lfs-authenticate o/r.git download");
    for (path, wanted) in [
        ("a b/$(x).git", "git-lfs-authenticate 'a b/$(x).git' upload"),
        ("a'b", r"git-lfs-authenticate 'a'\''b' upload"),
        ("~ann/r", "git-lfs-authenticate '~ann/r' upload"),
        ("a;b", "git-lfs-authenticate 'a;b' upload"),
        ("a\nb", "git-lfs-authenticate 'a\nb' upload"),
        ("/C:/r.git", "git-lfs-authenticate '/C:/r.git' upload"),
        ("a+b", "git-lfs-authenticate 'a+b' upload"),
        ("a!b", "git-lfs-authenticate 'a!b' upload"),
        ("é", "git-lfs-authenticate 'é' upload"),
        ("", "git-lfs-authenticate '' upload"),
        ("/A-z_0/@.git", "git-lfs-authenticate /A-z_0/@.git upload"),
    ] {
        assert_eq!(of(path, Way::Up).unwrap(), wanted);
    }
    assert!(crate::network_refused(&of("-x", Way::Up).unwrap_err()).is_some());
}

/// Only the server's word about this command leads to https in silence. Everything else is a reason that the person hears.
#[test]
fn a_command_that_is_missing_is_told_from_everything_else() {
    for (words, is_missing) in [
        ("sh: 1: git-lfs-authenticate: not found", true),
        ("bash: line 1: git-lfs-authenticate: command not found", true),
        ("zsh:1: command not found: git-lfs-authenticate", true),
        ("git-lfs-authenticate: Command not found.", true),
        ("exec: git-lfs-authenticate: No such file or directory", true),
        ("'git-lfs-authenticate' is not recognized as an internal or external command,", true),
        ("Welcome\nfatal: unrecognized command 'git-lfs-authenticate '/r.git' upload'", true),
        ("Unknown command", true),
        ("ssh: line 4: env: command not found\nwords of the program", false),
        ("sh: 1: env: not found", false),
        ("git-lfs-authenticate: repository not found", false),
        ("git-lfs-authenticate /r.git: not allowed", false),
        ("command not found: ssh", false),
        ("", false),
    ] {
        assert_eq!(names_no_command(words), is_missing, "{words}");
    }
}

#[test]
fn what_the_program_says_is_shown_only_without_the_answer() {
    let text = format!(r#"{{"header":{{"Authorization":"RemoteAuth {TOKEN}"}}}}"#);
    assert_eq!(shown("ERROR: no such repository\n", text.as_bytes(), &[]), "ERROR: no such repository");
    assert_eq!(shown(&format!("sent {TOKEN}"), text.as_bytes(), &[]), "");
    assert_eq!(shown(&format!("sent {TOKEN}"), b"", &[TOKEN.to_string()]), "");
    assert!(shown(&"x".repeat(100_000), b"", &[]).len() < 2_000);
}

fn endpoint() -> Endpoint {
    let found = endpoint::parsed("https://h.test/o/r.git/info/lfs").unwrap();
    Endpoint { ssh: Some(ADDRESS.to_string()), ..found }
}

fn given(number: usize, origin: &str, seconds: u64) -> Went {
    let headers = vec![("Authorization".to_string(), format!("RemoteAuth {TOKEN}-{number}"))];
    let until = Some(SystemTime::now() + Duration::from_secs(seconds));
    Went::Given(Given { url: format!("{origin}/x"), origin: origin.to_string(), headers, until })
}

/// Each address and direction has its question, and it is put once, however many threads want the sign-in, also a new one.
#[test]
fn the_server_is_asked_once_for_all_threads() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let ask = |_: String| -> Ask {
        Box::new(|_| {
            std::thread::sleep(Duration::from_millis(30));
            Ok(given(ASKED.fetch_add(1, Ordering::SeqCst), "https://l.test", 600))
        })
    };
    let sign_ins = SignIns::default();
    let first = sign_ins.reached(endpoint(), Way::Up, ask).unwrap();
    let second = sign_ins.reached(endpoint(), Way::Up, ask).unwrap();
    assert_eq!((ASKED.load(Ordering::SeqCst), first.endpoint.url.as_str()), (1, "https://l.test/x"));
    let (first, second) = (first.sign_in.unwrap(), second.sign_in.unwrap());
    assert!(Arc::ptr_eq(&first, &second));
    let refused = first.current();
    let next = |given: Arc<Given>| given.headers[0].1.clone();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(|| next(first.after(&refused).unwrap()))).collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), format!("RemoteAuth {TOKEN}-1"));
        }
    });
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
    assert_eq!(next(first.fresh().unwrap()), format!("RemoteAuth {TOKEN}-1"));
    assert!(first.secrets().contains(&format!("{TOKEN}-0")) && first.secrets().contains(&format!("{TOKEN}-1")));
    sign_ins.reached(endpoint(), Way::Down, ask).unwrap();
    assert_eq!(ASKED.load(Ordering::SeqCst), 3);
}

/// Each lasts a moment only. The last ones are known, so that no message repeats them, and not all that there ever were.
#[test]
fn sign_ins_of_long_ago_are_forgotten() {
    let asked = AtomicUsize::new(0);
    let ask = move |_: String| -> Ask {
        Box::new(move |_| Ok(given(asked.fetch_add(1, Ordering::SeqCst), "https://l.test", 1)))
    };
    let sign_in = SignIns::default().reached(endpoint(), Way::Up, ask).unwrap().sign_in.unwrap();
    for _ in 0..100 {
        sign_in.fresh().unwrap();
    }
    let known: Vec<String> = sign_in.secrets().into_iter().filter(|secret| secret != "RemoteAuth").collect();
    assert_eq!(known, (100 - MOST_BEFORE..=100).map(|number| format!("{TOKEN}-{number}")).collect::<Vec<_>>());
}

/// A sign-in that ends in a moment is replaced before it is used, but only by one for the same server.
#[test]
fn a_sign_in_that_runs_out_is_renewed_at_the_same_server_only() {
    let renewed = |then: &'static str| {
        let asked = AtomicUsize::new(0);
        let ask = move |_: String| -> Ask {
            Box::new(move |_| match asked.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(given(0, "https://l.test", 5)),
                _ if then.is_empty() => Ok(Went::NoCommand),
                number => Ok(given(number, then, 600)),
            })
        };
        let sign_in = SignIns::default().reached(endpoint(), Way::Down, ask).unwrap().sign_in.unwrap();
        sign_in.fresh().map(|given| given.headers[0].1.clone()).map_err(|error| format!("{error:#}"))
    };
    assert_eq!(renewed("https://l.test").unwrap(), format!("RemoteAuth {TOKEN}-1"));
    assert!(renewed("https://l.test:8443").unwrap_err().contains("another server"));
    assert!(renewed("").unwrap_err().contains("no sign-in"));
}

#[test]
fn an_address_that_is_no_ssh_address_of_the_person_asks_nobody() {
    let plain = Endpoint { ssh: None, ..endpoint() };
    let reached = SignIns::default().reached(plain, Way::Down, |_| panic!("asked")).unwrap();
    assert!(reached.endpoint.url == "https://h.test/o/r.git/info/lfs" && reached.sign_in.is_none());
}

#[test]
fn a_debug_text_has_nothing_of_the_answer() {
    let ask = |_: String| -> Ask { Box::new(|_| Ok(given(0, "https://l.test", 600))) };
    let reached = SignIns::default().reached(endpoint(), Way::Down, ask).unwrap();
    let sign_in = reached.sign_in.clone().unwrap();
    let said = format!("{reached:?} {:?} {:?}", sign_in, given(0, "https://l.test", 600));
    assert!(!said.contains(TOKEN) && !said.contains("Authorization"), "{said}");
}
