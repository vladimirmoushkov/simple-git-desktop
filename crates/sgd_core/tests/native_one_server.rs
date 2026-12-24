//! An address whose server can be read in two ways is refused before anything is sent, on every way an address comes in; a plain
//! one goes where it says. (The readings themselves: `one_server.rs`.) Git 2.56.1 goes to the first server of `http://A?@B/x`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, needs_sign_in};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const REFUSED: &str = "can be read in two ways";
const SECRET: &str = "not-a-real-secret";

/// A server that keeps what it is sent. It answers 401, or sends `/moved` on to `to`.
struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    to: Arc<Mutex<String>>,
}

impl Server {
    fn new() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, to) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(String::new())));
        let (kept, target) = (seen.clone(), to.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
                let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let answer = if head.starts_with("GET /moved") {
                    format!("302 Found\r\nLocation: {}", target.lock().unwrap())
                } else {
                    "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"".to_string()
                };
                kept.lock().unwrap().push(head);
                let _ = write!(stream, "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        Server { port, seen, to }
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

struct World {
    sandbox: Sandbox,
    /// The one the settings are for, and another one.
    first: Server,
    second: Server,
    git: Git,
}

/// One for the whole program, since libgit2 has its configuration once per process.
fn world() -> std::sync::MutexGuard<'static, World> {
    static WORLD: OnceLock<Mutex<World>> = OnceLock::new();
    let made = WORLD.get_or_init(|| {
        let sandbox = Sandbox::new("one_server");
        common::git_executable();
        let (first, second) = (Server::new(), Server::new());
        let config = sandbox.path(&["global.config"]);
        std::fs::write(
            &config,
            format!("[http \"http://127.0.0.1:{}/\"]\n\textraHeader = X-Test: for-the-first\n", first.port),
        )
        .unwrap();
        let git = common::native([
            ("GIT_CONFIG_GLOBAL".to_string(), config.to_string_lossy().into_owned()),
            ("SSH_AUTH_SOCK".to_string(), String::new()),
        ]);
        Mutex::new(World { sandbox, first, second, git })
    });
    made.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A repository with one commit whose branch follows `origin/main`.
fn repository(sandbox: &Sandbox, name: &str, url: &str) -> std::path::PathBuf {
    let work = sandbox.init(name);
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "one");
    for (key, value) in [
        ("remote.origin.url", url),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
    ] {
        run(&work, &["config", key, value]);
    }
    work
}

/// Adds a submodule `lib` with this address in `.gitmodules`, as a clone finds it.
fn with_submodule(work: &Path, url: &str) {
    let id = run(work, &["rev-parse", "HEAD"]).trim().to_string();
    run(work, &["config", "-f", ".gitmodules", "submodule.lib.path", "lib"]);
    run(work, &["config", "-f", ".gitmodules", "submodule.lib.url", url]);
    run(work, &["add", ".gitmodules"]);
    run(work, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},lib")]);
    std::fs::create_dir_all(work.join("lib")).unwrap();
    run(work, &["commit", "-qm", "with a submodule"]);
}

#[test]
fn an_address_with_two_servers_is_refused_on_every_way() {
    let world = world();
    let World { sandbox, first, second, git } = &*world;
    let (a, b) = (format!("127.0.0.1:{}", first.port), format!("127.0.0.1:{}", second.port));
    let forms = [
        format!("http://{a}?@{b}/x"),
        format!("http://{a}#@{b}/x"),
        format!("http://{a}\\@{b}/x"),
        format!("http://ann:{SECRET}#@{a}?@{b}/x"),
        format!("http://127.0.0.1:{}/x", u32::from(first.port) + 65536),
        format!("ssh://{a}%2f@{b}/x"),
        format!("git://{a}#@{b}/x"),
    ];
    let mut failures = Vec::new();
    let mut check = |what: String, answer: anyhow::Result<()>| {
        let said = answer.err().map(|error| format!("{error:#}")).unwrap_or_default();
        let (at_first, at_second) = (first.take(), second.take());
        if !said.contains(REFUSED) || said.contains(SECRET) || !at_first.is_empty() || !at_second.is_empty() {
            let header = at_second.iter().any(|head| head.contains("X-Test"));
            failures.push(format!(
                "{what}: requests {} and {}, the header at the second: {header}; {}",
                at_first.len(),
                at_second.len(),
                said.lines().next().unwrap_or_default()
            ));
        }
    };
    let never = Cancel::new();
    for (index, form) in forms.iter().enumerate() {
        let work = repository(sandbox, &format!("work-{index}"), form);
        let at = git.open(&work).unwrap();
        check(format!("fetch {form}"), git.fetch(&at, &never, None).map(drop));
        check(format!("pull {form}"), git.pull(&at, None).map(drop));
        check(format!("push {form}"), git.push(&at, "main", None, None).map(drop));
        check(format!("connection check {form}"), git.check_remote(&at, "origin", &never, None));
        let target = sandbox.path(&[&format!("clone-{index}")]);
        // (a typed address with a `?` or something like a password has a refusal of its own)
        if !form.contains(['?', '\\']) && !form.contains(SECRET) {
            check(format!("clone {form}"), git.clone_repository(form, &target, &never, None).map(drop));
        }
        assert!(!target.exists());

        // the address of the remote is good, and becomes this one
        let (scheme, rest) = form.split_once("://").unwrap();
        run(&work, &["config", "remote.origin.url", "short:x"]);
        run(&work, &["config", &format!("url.{scheme}://{}.insteadOf", rest.strip_suffix('x').unwrap()), "short:"]);
        check(format!("fetch, insteadOf {form}"), git.fetch(&at, &never, None).map(drop));
        run(&work, &["config", "remote.origin.url", &format!("http://{a}/x")]);
        run(&work, &["config", "remote.origin.pushurl", form]);
        check(format!("push, pushurl {form}"), git.push(&at, "main", None, None).map(drop));

        if form.starts_with("http") {
            let work = repository(sandbox, &format!("above-{index}"), &format!("http://{a}/x"));
            with_submodule(&work, form);
            let at = git.open(&work).unwrap();
            let lib = ["lib".to_string()];
            check(format!("submodule {form}"), git.initialize_submodules(&at, &lib, None, &never).map(drop));
            let work = repository(sandbox, &format!("relative-{index}"), form);
            with_submodule(&work, "../lib");
            let at = git.open(&work).unwrap();
            check(format!("relative submodule {form}"), git.initialize_submodules(&at, &lib, None, &never).map(drop));
        }
    }
    // a server that sends on to such an address: nothing goes to the second
    for form in forms.iter().filter(|form| form.starts_with("http")) {
        *first.to.lock().unwrap() = format!("{form}/info/refs?service=git-upload-pack");
        let work = repository(sandbox, &format!("moved-{}", form.len()), &format!("http://{a}/moved"));
        let answer = git.fetch(&git.open(&work).unwrap(), &never, None);
        let at_second = second.take();
        first.take();
        if answer.is_ok() || !at_second.is_empty() {
            failures.push(format!("redirect to {form}: {} requests at the second", at_second.len()));
        }
        std::fs::remove_dir_all(&work).unwrap();
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// The sign-in given for one server is not offered to another, and the question names no other.
#[test]
fn a_sign_in_stays_with_its_server() {
    let world = world();
    let World { sandbox, first, second: _, git } = &*world;
    git.set_session_credential("http://good.test/", "ann", SECRET);
    let mut failures = Vec::new();
    for (index, form) in [
        "http://good.test%2f.evil.test/x",
        "http://good.test%23.evil.test/x",
        "http://good.test%3f.evil.test/x",
        "http://good.test#@evil.test/x",
        "http://good.test?@evil.test/x",
    ]
    .iter()
    .enumerate()
    {
        let work = repository(sandbox, &format!("sign-in-{index}"), form);
        // (the proxy answers for every name, so none is looked up)
        run(&work, &["config", "http.proxy", &format!("http://127.0.0.1:{}", first.port)]);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let seen = first.take();
        let sent = seen.iter().any(|head| head.to_ascii_lowercase().contains("\r\nauthorization: basic"));
        let asked = needs_sign_in(&error).map(|question| question.host.clone());
        if sent || !seen.is_empty() || asked.is_some() || !format!("{error:#}").contains(REFUSED) {
            failures
                .push(format!("{form}: {} requests, the password sent: {sent}, a question for {asked:?}", seen.len()));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// A user name with such characters, written as it has to be, still gets its sign-in.
#[test]
fn an_encoded_user_name_signs_in() {
    let world = world();
    let World { sandbox, first, git, .. } = &*world;
    for (index, (encoded, name)) in
        [("eve%3F", "eve?"), ("eve%23", "eve#"), ("eve%5C", "eve\\"), ("eve%40corp", "eve@corp"), ("eve%2F", "eve/")]
            .iter()
            .enumerate()
    {
        git.set_session_credential(&format!("http://127.0.0.1:{}/", first.port), name, SECRET);
        let work =
            repository(sandbox, &format!("encoded-{index}"), &format!("http://{encoded}@127.0.0.1:{}/x", first.port));
        git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let sent = first.take().iter().any(|head| head.to_ascii_lowercase().contains("\r\nauthorization: basic"));
        println!("{encoded}: sent {sent}");
        assert!(sent, "{encoded}");
    }
}

/// The person's ssh program is not started for such an address. (A stand-in, never the machine's ssh.)
#[cfg(unix)]
#[test]
fn no_ssh_program_is_started_for_two_servers() {
    let world = world();
    let World { sandbox, .. } = &*world;
    let (program, record) = (sandbox.path(&["stand-in"]), sandbox.path(&["record"]));
    std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", record.display())).unwrap();
    common::make_executable(&program).unwrap();
    let mut failures = Vec::new();
    for (index, (form, plain)) in [
        ("ssh://ann@evil.test%2f@good.test/x", false),
        ("ssh://ann@evil.test%2f@good.test", false),
        ("ssh://%5bevil.test%5d@good.test/x", false),
        ("evil.test:x@good.test:y", false),
        ("ssh://ann@good.test/x", true),
        ("ann@good.test:x", true),
    ]
    .iter()
    .enumerate()
    {
        let work = repository(sandbox, &format!("ssh-{index}"), form);
        run(&work, &["config", "core.sshCommand", &program.to_string_lossy()]);
        run(&work, &["config", "ssh.variant", "ssh"]);
        let git = &world.git;
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let started = std::fs::read_to_string(&record).unwrap_or_default();
        let _ = std::fs::remove_file(&record);
        if started.is_empty() == *plain || format!("{error:#}").contains(REFUSED) == *plain {
            failures.push(format!("{form}: started with {started:?}; {error:#}"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn a_plain_address_goes_where_it_says() {
    let world = world();
    let World { sandbox, first, second, git } = &*world;
    let a = format!("127.0.0.1:{}", first.port);
    for (index, form) in [
        format!("http://{a}/x"),
        format!("http://{a}/x?@127.0.0.1:{}/y", second.port),
        format!("http://ann@{a}/x"),
        format!("http://ann%40corp%3F%23:p%2Fw@{a}/x"),
    ]
    .iter()
    .enumerate()
    {
        let work = repository(sandbox, &format!("plain-{index}"), form);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        assert!(!format!("{error:#}").contains(REFUSED), "{form}: {error:#}");
        let seen = first.take();
        assert!(!seen.is_empty() && seen.iter().all(|head| head.contains("X-Test: for-the-first")), "{form}: {seen:?}");
        assert!(second.take().is_empty(), "{form}");
    }
}

/// Where a side goes for `url`: the server in its first request to a proxy, which it tells the name (none is looked up), or the
/// arguments its ssh program gets.
#[cfg(unix)]
fn goes_to(world: &World, side: &str, name: &str, url: &str) -> Result<String, String> {
    let World { sandbox, first, git, .. } = world;
    let work = repository(sandbox, &format!("{name}-{side}"), url);
    run(&work, &["config", "http.proxy", &format!("http://127.0.0.1:{}", first.port)]);
    let (program, record) = (sandbox.path(&["stand-in-too"]), sandbox.path(&["record-too"]));
    std::fs::write(&program, format!("#!/bin/sh\nprintf '[%s]' \"$@\" >> '{}'\nexit 1\n", record.display())).unwrap();
    common::make_executable(&program).unwrap();
    run(&work, &["config", "core.sshCommand", &program.to_string_lossy()]);
    run(&work, &["config", "ssh.variant", "ssh"]);
    let said = if side == "Git" {
        let output = common::command().current_dir(&work).args(["-c", "protocol.version=0", "fetch"]).output().unwrap();
        String::from_utf8_lossy(&output.stderr).into_owned()
    } else {
        format!("{:#}", git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err())
    };
    let started = std::fs::read_to_string(&record).unwrap_or_default();
    let _ = std::fs::remove_file(&record);
    if !started.is_empty() {
        return Ok(started.replace("[-o][BatchMode=yes]", ""));
    }
    let seen = first.take();
    let Some(line) = seen.first().and_then(|head| head.lines().next()) else { return Err(said) };
    let target = line.split(' ').nth(1).unwrap_or_default();
    let (standard, server) = match target.strip_prefix("http://") {
        Some(rest) => ("80", rest.split('/').next().unwrap_or_default()),
        None => ("443", target),
    };
    let server = server.rsplit('@').next().unwrap_or_default().to_ascii_lowercase();
    // (the port as a number: `:0443` is 443)
    Ok(match server.rsplit_once(':').map(|(host, port)| (host, port.trim_start_matches('0'))) {
        Some((host, port)) if port == standard => host.to_string(),
        Some((host, port)) if port.bytes().all(|c| c.is_ascii_digit()) => format!("{host}:{port}"),
        _ => server,
    })
}

/// What people use goes where Git 2.56.1 goes.
#[cfg(unix)]
#[test]
fn honest_addresses_go_where_gits_go() {
    let world = world();
    let mut failures = Vec::new();
    for (index, url) in [
        "http://my_host.test/x",
        "http://Example.TEST/x",
        "http://example.test./x",
        "http://xn--bcher-kva.test/x",
        "http://192.0.2.7/x",
        "http://[::1]/x",
        "http://[::1]:8080/x",
        "http://localhost.test:3000/x",
        "http://example.test:/x",
        "http://example.test:0080/x",
        "https://example.test:0443/x",
        "https://example.test/x",
        "http://ann%40corp@example.test/x",
        "http://@example.test/x",
        "http://ann:@example.test/x",
        "http://:p@example.test/x",
        "http://ann:p:q+r@example.test/x",
        "http://example.test/~ann/x",
        "http://example.test/my%20work/b%C3%BCcher",
        "http://example.test/a?b@c.test",
        "http://example.test/a#b@c.test",
        "ssh://ann@example.test/x",
        "ssh://ann%40corp@example.test:2222/x",
        "ssh://ann@[::1]:22/x",
        "ssh://ann@[::1]/~/x",
        "ssh+git://example.test/x",
        "git+ssh://example.test:/x",
        "ann@example.test:x",
        "example.test:~ann/x",
        "ann@[::1]:x",
        "[::1]:x",
        "ssh://example%2etest/x",
        "ssh://a.test#@example.test/x",
        "ssh://example.test:99999/x",
        "ssh://[example.test]:22/x",
        "ssh://[example.test:22]/x",
        "ssh://[ann@example.test]:22/x",
        "ssh://[fe80::1%25eth0]/x",
        "[ann@example.test:2222]:x",
        "a!b:x",
        "a@b@example.test:x",
        "ann@example.test:my work/b\u{fc}cher",
    ]
    .iter()
    .enumerate()
    {
        let [theirs, ours] = ["Git", "ours"].map(|side| goes_to(&world, side, &format!("honest-{index}"), url));
        println!("{url}: {theirs:?}");
        if ours != theirs || ours.is_err() {
            failures.push(format!("{url}: Git {theirs:?}, ours {ours:?}"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// Known differences: Git goes somewhere with these, ours refuses them by name.
#[cfg(unix)]
#[test]
fn what_only_git_takes() {
    let world = world();
    let mut failures = Vec::new();
    for (index, url) in [
        "http://ann\\smith@example.test/x",
        "http://example%2etest/x",
        "http://example.test?x",
        "http://[fe80::1%25eth0]/x",
        "example.test:x@y:z",
    ]
    .iter()
    .enumerate()
    {
        let [theirs, ours] = ["Git", "ours"].map(|side| goes_to(&world, side, &format!("only-{index}"), url));
        println!("{url}: {theirs:?}");
        if theirs.is_err() || !ours.as_ref().is_err_and(|said| said.contains(REFUSED)) {
            failures.push(format!("{url}: Git {theirs:?}, ours {ours:?}"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}
