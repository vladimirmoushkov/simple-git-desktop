//! A server that is slow but answers. Every wait is cut in slices of 50 ms and a call that gave up is made again
//! (`third_party/libgit2-sys/README.md`, patch 30), so an answer that takes longer than a slice must change nothing: the same
//! result as from a fast server, nothing sent twice, no sign-in tried twice, and a refusal stays a refusal.
//!
//! Between the client and the fixtures' servers stands a relay of this test. It holds back every answer for 120 to 200 ms, and
//! does so again and again within a pack, in both directions. Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; says `NOT RUN`
//! without it.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, Server, USER, commit, engine_variables, init, oracle_command, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, GitAuthentication, GitAuthenticationKind, StoredCredential, is_cancelled,
    needs_sign_in, timed_out,
};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

/// Passes on what comes, in small pieces: after a silence, and after each 200,000 bytes, only when 120 to 200 ms have passed.
fn pass_on(mut from: TcpStream, mut to: TcpStream) {
    let (mut buffer, mut since_a_pause, mut last, mut turn) = ([0; 3000], usize::MAX, Instant::now(), 0);
    while let Ok(count @ 1..) = from.read(&mut buffer) {
        if since_a_pause > 200_000 || last.elapsed() > Duration::from_millis(20) {
            turn += 1;
            std::thread::sleep(Duration::from_millis([120, 200, 150, 170][turn % 4]));
            since_a_pause = 0;
        }
        since_a_pause += count;
        if to.write_all(&buffer[..count]).is_err() {
            break;
        }
        last = Instant::now();
    }
    let _ = to.shutdown(Shutdown::Write);
}

/// The OpenSSH the Git beside the engine uses, as a word for `sh`. (The first `ssh` in `PATH` is a stand-in that fails: a test
/// gives the real one every path itself.)
#[cfg(target_os = "linux")]
fn openssh() -> String {
    let program = harness::no_ssh::real_ssh().expect("NOT RUN: this test needs an OpenSSH client");
    format!("'{}'", program.display())
}

/// The same with one key and with files of its own, given by a configuration file: `sh` takes the backslashes out of a path of
/// Windows that has no quotes, and Windows' own OpenSSH knows no `/dev/null`.
fn openssh_with(scratch: &Scratch, name: &str, key: &Path) -> String {
    let slashes = |path: &Path| path.display().to_string().replace('\\', "/");
    let config = scratch.path(&format!("{name}.config"));
    let text = format!(
        "Host *\n  IdentityFile \"{}\"\n  IdentitiesOnly yes\n  IdentityAgent none\n  BatchMode yes\n  \
         StrictHostKeyChecking no\n  UserKnownHostsFile \"{}\"\n  GlobalKnownHostsFile \"{}\"\n",
        slashes(key),
        slashes(&scratch.path(&format!("{name}.known"))),
        slashes(&scratch.path("none"))
    );
    std::fs::write(&config, text).unwrap();
    let program = harness::no_ssh::real_ssh().expect("NOT RUN: this test needs an OpenSSH client");
    println!("the ssh of the Git beside the engine: {}", program.display());
    format!("\"{}\" -F \"{}\"", slashes(&program), slashes(&config))
}

/// A relay to `port`; its own port.
fn slow(port: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let own = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (Ok(client), Ok(server)) = (client, TcpStream::connect(("127.0.0.1", port))) else { return };
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            let (client_too, server_too) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            std::thread::spawn(move || pass_on(client, server));
            std::thread::spawn(move || pass_on(server_too, client_too));
        }
    });
    own
}

/// Bytes that cannot be made smaller.
fn noise(mut state: u32, size: usize) -> Vec<u8> {
    let next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    };
    std::iter::repeat_with(next).take(size).collect()
}

const LARGE: usize = 3_000_000;

fn add_noise(work: &Path, name: &str, seed: u32, size: usize) {
    std::fs::write(work.join(name), noise(seed, size)).unwrap();
    run_git(work, &["add", name]);
    run_git(work, &["commit", "--quiet", "-m", name]);
}

/// What the server logged since `since` lines, the key exchanges first: the SSH server's thread for a connection tells of its
/// key exchange when it gets to it, before or after the sign-in, which another thread logs.
fn logged(server: &Server, since: usize) -> Vec<String> {
    // (the server writes its last line after the client has its answer)
    std::thread::sleep(Duration::from_millis(400));
    let mut lines = server.log_lines().split_off(since);
    lines.sort_by_key(|line| !line.starts_with("kex "));
    lines
}

fn sign_ins(lines: &[String]) -> Vec<String> {
    lines.iter().filter(|line| line.starts_with("auth ")).cloned().collect()
}

fn know(ports: &[u16]) {
    let folder = init().root.join("home/.ssh");
    std::fs::create_dir_all(&folder).unwrap();
    let key = init().servers.host_public_key(false);
    let text: String = ports.iter().map(|port| format!("[127.0.0.1]:{port} {key}\n")).collect();
    std::fs::write(folder.join("known_hosts"), text).unwrap();
}

fn profile(kind: GitAuthenticationKind, key: Option<&Path>) -> GitAuthentication {
    GitAuthentication { kind, client_path: None, key_path: key.map(|key| key.to_string_lossy().into_owned()) }
}

fn engine() -> Git {
    init();
    let git = harness::git(engine_variables());
    git.set_network_timeouts(Duration::from_secs(20), Duration::from_secs(20));
    git
}

/// A clone, a push of `size` bytes and a fetch of as many with the engine; each result is compared with the server's repository.
fn round(
    scratch: &Scratch,
    git: &Git,
    bare: &Path,
    address: &str,
    name: &str,
    profile: Option<&GitAuthentication>,
    size: usize,
) -> Duration {
    let begun = Instant::now();
    let to = scratch.path(name);
    let profiles = profile.map(|profile| HashMap::from([("origin".to_string(), profile.clone())]));
    let location = git
        .clone_repository(address, &to, &Cancel::new(), profile)
        .unwrap_or_else(|error| panic!("{name}: clone: {error:#}"));
    let tip = |folder: &Path, of: &str| run_git(folder, &["rev-parse", of]);
    assert_eq!(tip(&to, "HEAD"), tip(bare, "main"), "{name}");
    assert_eq!(run_git(&to, &["status", "--porcelain"]), "", "{name}");
    add_noise(&to, "pushed.bin", 77, size);
    git.push(&location, "main", None, profiles.as_ref()).unwrap_or_else(|error| panic!("{name}: push: {error:#}"));
    assert_eq!(tip(&to, "HEAD"), tip(bare, "main"), "{name}");
    // another person's commit
    let other = scratch.path(&format!("{name}-other"));
    run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), other.to_str().unwrap()]);
    add_noise(&other, "fetched.bin", 99, size);
    run_git(&other, &["push", "--quiet", "origin", "main"]);
    git.fetch(&location, &Cancel::new(), profiles.as_ref()).unwrap_or_else(|error| panic!("{name}: fetch: {error:#}"));
    assert_eq!(tip(&to, "origin/main"), tip(bare, "main"), "{name}");
    for folder in [&to, bare] {
        run_git(folder, &["fsck", "--strict"]);
    }
    begun.elapsed()
}

fn seed(scratch: &Scratch, server: &Server, name: &str, size: usize) -> PathBuf {
    let bare = server.bare(name);
    let work = scratch.work(&format!("seed-{name}"));
    commit(&work, "b.txt", "b\n", "two");
    add_noise(&work, "large.bin", 5, size);
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    bare
}

fn is_a_refusal(what: &str, error: &anyhow::Error) {
    assert!(timed_out(error).is_none() && !is_cancelled(error), "{what}: {error:#}");
    let text = format!("{error:#}").to_lowercase();
    assert!(!text.contains("in time") && !text.contains("timed out"), "{what}: {error:#}");
}

#[test]
fn over_ssh_a_slow_server_gives_the_same_and_sees_no_sign_in_twice() {
    gated!();
    let scratch = Scratch::new("slow_ssh");
    let keys = &init().servers.keys;
    let server = harness::ssh_backend("slow-ssh", &["--window", "60000"]);
    let relay = slow(server.port);
    know(&[server.port, relay]);
    let at = |port: u16, name: &str| format!("ssh://git@127.0.0.1:{port}/{name}.git");
    let right = profile(GitAuthenticationKind::OpenSshKey, Some(&keys.ed25519));
    let mut seen = Vec::new();
    for (name, port) in [("fast", server.port), ("slow", relay)] {
        let bare = seed(&scratch, &server, name, LARGE);
        let since = server.log_lines().len();
        let took = round(&scratch, &engine(), &bare, &at(port, name), name, Some(&right), LARGE);
        let lines: Vec<String> = logged(&server, since).iter().map(|line| line.replace(name, "NAME")).collect();
        println!("EVIDENCE|slow server: ssh {name}: {took:?}, {} sign-in lines", sign_ins(&lines).len());
        seen.push(lines);
    }
    assert_eq!(seen[0], seen[1], "fast and slow");

    // one clone each, next to Git's, with the right key and with one the server does not know
    for (what, key) in [("right", &keys.ed25519), ("wrong", &keys.stranger)] {
        let mut counts = Vec::new();
        for (who, port) in [("git", relay), ("fast", server.port), ("slow", relay)] {
            let since = server.log_lines().len();
            let to = scratch.path(&format!("{what}-{who}"));
            let fine = if who == "git" {
                let ssh = openssh_with(&scratch, what, key);
                let mut command = oracle_command(&scratch.dir);
                command.args(["clone", "--quiet", &at(port, "fast")]).arg(&to).env("GIT_SSH_COMMAND", ssh);
                let output = command.output().unwrap();
                println!("{what} key, git: {}, {}", output.status, String::from_utf8_lossy(&output.stderr));
                output.status.success()
            } else {
                let profile = profile(GitAuthenticationKind::OpenSshKey, Some(key));
                let ended = engine().clone_repository(&at(port, "fast"), &to, &Cancel::new(), Some(&profile));
                if let Err(error) = &ended {
                    println!("{what} key, {who}: {error:#}");
                    is_a_refusal(what, error);
                }
                ended.is_ok()
            };
            assert_eq!(fine, what == "right", "{what} key, {who}");
            counts.push(sign_ins(&logged(&server, since)));
            println!("EVIDENCE|slow server: ssh {what} key: {who}: {:?}", counts.last().unwrap());
        }
        assert_eq!(counts[1], counts[2], "{what} key: fast and slow");
        assert_eq!(counts[0], counts[2], "{what} key: Git and the engine");
    }
}

/// The window is what the server lets the client send before it has to ask: with a small one a push stops and goes on for
/// every few packets.
#[test]
fn over_ssh_a_push_through_a_small_window_arrives_whole() {
    gated!();
    let scratch = Scratch::new("slow_window");
    let server = harness::ssh_backend("slow-window", &["--window", "20000"]);
    let relay = slow(server.port);
    know(&[server.port, relay]);
    let right = profile(GitAuthenticationKind::OpenSshKey, Some(&init().servers.keys.ed25519));
    let mut seen = Vec::new();
    for (name, port) in [("fast", server.port), ("slow", relay)] {
        let bare = seed(&scratch, &server, name, 300_000);
        let since = server.log_lines().len();
        let address = format!("ssh://git@127.0.0.1:{port}/{name}.git");
        let took = round(&scratch, &engine(), &bare, &address, name, Some(&right), 300_000);
        println!("EVIDENCE|slow server: ssh, small window {name}: {took:?}");
        seen.push(logged(&server, since).iter().map(|line| line.replace(name, "NAME")).collect::<Vec<_>>());
    }
    assert_eq!(seen[0], seen[1], "fast and slow");
}

/// OpenSSH's own agent, started here on a socket in this test's folder and named by `SSH_AUTH_SOCK` of this process.
#[cfg(target_os = "linux")]
struct Agent(std::process::Child, PathBuf);

#[cfg(target_os = "linux")]
impl Agent {
    fn start(folder: &Path, keys: &[&Path]) -> Agent {
        use std::process::{Command, Stdio};
        let (socket, log) = (folder.join("agent"), folder.join("agent.log"));
        let child = Command::new("ssh-agent")
            .args(["-d", "-a"])
            .arg(&socket)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("ssh-agent");
        let agent = Agent(child, log);
        let begun = Instant::now();
        while !socket.exists() {
            assert!(begun.elapsed() < Duration::from_secs(10), "ssh-agent made no socket at {}", socket.display());
            std::thread::sleep(Duration::from_millis(10));
        }
        for key in keys {
            let added = Command::new("ssh-add").arg("-q").arg(key).env("SSH_AUTH_SOCK", &socket).status();
            assert!(added.unwrap().success());
        }
        // SAFETY: `gated` runs one test at a time, and no operation of another thread reads it now.
        unsafe { std::env::set_var("SSH_AUTH_SOCK", &socket) };
        agent
    }

    /// How often it was asked for a signature so far.
    fn signatures(&self) -> usize {
        let log = std::fs::read_to_string(&self.1).unwrap();
        log.lines().filter(|line| line.contains("process_sign_request2: entering")).count()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Agent {
    fn drop(&mut self) {
        let _ = (self.0.kill(), self.0.wait());
        // SAFETY: as in `start`.
        unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_agents_key_signs_once_for_a_slow_server() {
    gated!();
    let scratch = Scratch::new("slow_agent");
    let keys = &init().servers.keys;
    let server = harness::ssh_backend("slow-agent", &[]);
    let relay = slow(server.port);
    know(&[server.port, relay]);
    seed(&scratch, &server, "a", LARGE);
    // (the server does not know the first key)
    let agent = Agent::start(&scratch.dir, &[&keys.stranger, &keys.ed25519]);
    let mut seen = Vec::new();
    for (who, port) in [("git", relay), ("fast", server.port), ("slow", relay)] {
        let (since, signed) = (server.log_lines().len(), agent.signatures());
        let to = scratch.path(who);
        let address = format!("ssh://git@127.0.0.1:{port}/a.git");
        if who == "git" {
            let ssh = openssh()
                + " -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
                       -o IdentityFile=none";
            let mut command = oracle_command(&scratch.dir);
            command.args(["clone", "--quiet", &address]).arg(&to).env("GIT_SSH_COMMAND", ssh);
            let output = command.env("SSH_AUTH_SOCK", scratch.path("agent")).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        } else {
            let profile = profile(GitAuthenticationKind::OpenSshAgent, None);
            engine()
                .clone_repository(&address, &to, &Cancel::new(), Some(&profile))
                .unwrap_or_else(|error| panic!("{who}: {error:#}"));
        }
        seen.push((sign_ins(&logged(&server, since)), agent.signatures() - signed));
        println!("EVIDENCE|slow server: ssh agent: {who}: {:?}", seen.last().unwrap());
    }
    assert_eq!(seen[1], seen[2], "fast and slow");
    assert_eq!(seen[0], seen[2], "Git and the engine");
    assert_eq!(seen[2].1, 1, "signatures");
}

#[derive(Debug)]
struct Saved(String, &'static str);

impl CredentialStore for Saved {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        Ok((service == self.0).then(|| StoredCredential { username: USER.into(), secret: self.1.into() }))
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }
}

#[test]
fn over_https_a_slow_server_gives_the_same_and_sees_no_password_twice() {
    gated!();
    let scratch = Scratch::new("slow_https");
    let (cert, key, der) = harness::certificate("slow-tls");
    let (cert, key) = (cert.to_str().unwrap(), key.to_str().unwrap());
    let server =
        harness::backend("slow-https", &["--tls-cert", cert, "--tls-key", key, "--user", USER, "--password", PASSWORD]);
    let relay = slow(server.port);
    let git = |port: u16, password: &'static str| {
        let git = engine();
        git.trust_certificate("127.0.0.1", port, &std::fs::read(&der).unwrap());
        git.set_credential_store(Arc::new(Saved(format!("https://127.0.0.1:{port}"), password)));
        git
    };
    let mut seen = Vec::new();
    for (name, port) in [("fast", server.port), ("slow", relay)] {
        let bare = seed(&scratch, &server, name, LARGE);
        let since = server.log_lines().len();
        let address = format!("https://127.0.0.1:{port}/{name}.git");
        let took = round(&scratch, &git(port, PASSWORD), &bare, &address, name, None, LARGE);
        let lines: Vec<String> = logged(&server, since).iter().map(|line| line.replace(name, "NAME")).collect();
        println!("EVIDENCE|slow server: https {name}: {took:?}, {lines:?}");
        seen.push(lines);
    }
    assert_eq!(seen[0], seen[1], "fast and slow");

    // a wrong password is refused after as many tries as at a fast server and as Git's, and never called a timeout
    let mut counts = Vec::new();
    for (who, port) in [("git", relay), ("fast", server.port), ("slow", relay)] {
        let since = server.log_lines().len();
        let to = scratch.path(&format!("wrong-{who}"));
        if who == "git" {
            let address = format!("https://{USER}:wrong@127.0.0.1:{port}/fast.git");
            let mut command = oracle_command(&scratch.dir);
            command.args(["-c", "credential.helper=", "clone", "--quiet", &address]).arg(&to);
            assert!(!command.env("GIT_SSL_NO_VERIFY", "1").output().unwrap().status.success());
        } else {
            let address = format!("https://127.0.0.1:{port}/fast.git");
            let error = git(port, "wrong").clone_repository(&address, &to, &Cancel::new(), None).unwrap_err();
            is_a_refusal(who, &error);
            assert!(needs_sign_in(&error).is_some(), "{who}: {error:#}");
        }
        assert!(!to.exists(), "{who}");
        let lines = logged(&server, since);
        println!("EVIDENCE|slow server: https wrong password: {who}: {lines:?}");
        counts.push(lines.iter().filter(|line| line.ends_with(" auth")).count());
    }
    assert_eq!((counts[0], counts[1]), (counts[2], counts[2]), "tries with the password: Git, fast, slow");
}
