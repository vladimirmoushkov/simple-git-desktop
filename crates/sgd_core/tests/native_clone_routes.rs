//! Where the time of a clone goes, by the way it is made (a folder, `file://`, http, https, ssh), of a fetch and of a push,
//! next to Git, over the fixtures' servers on 127.0.0.1. All but one test are measurements (`#[ignore]`), run through the
//! build slot with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 SGD_ROUTES_FROM=<bare repository>[:<bare repository>...]`,
//! `--ignored` and `--nocapture`. `SGD_ROUTES_ROUNDS` (3) rounds in turns; `SGD_ROUTES` names some of the ways.
//!
//! The parts, medians in seconds: until the first object arrives (the server counts and packs; the test's web server sends
//! nothing before its Git is done), receiving, resolving the deltas, what follows until the first file, and the files. Git's come from
//! its own trace (`GIT_TRACE2_EVENT`), the engine's from what it reports.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, oracle_command, remove_all, run_git, serial};
use sgd_core::{Cancel, Git, GitAuthentication, GitAuthenticationKind, Progress};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Seconds from the start: the first object, the last one received, the deltas resolved, the first file, the end.
#[derive(Clone, Copy, Default, Debug)]
struct Marks {
    first: Option<f64>,
    received: Option<f64>,
    resolved: Option<f64>,
    files: Option<f64>,
    end: f64,
}

impl Marks {
    /// Waiting, receiving, resolving, between, files, all.
    fn parts(&self) -> [f64; 6] {
        let files = self.files.unwrap_or(self.end);
        let first = self.first.unwrap_or(files);
        let received = self.received.unwrap_or(first);
        let resolved = self.resolved.unwrap_or(received);
        [first, received - first, resolved - received, files - resolved, self.end - files, self.end]
    }
}

/// `git <arguments>` in `folder`, with its own trace read back.
fn traced(folder: &Path, arguments: &[&str], more: &[(&str, String)]) -> Marks {
    let trace = init().root.join("trace");
    let _ = std::fs::remove_file(&trace);
    let begun = Instant::now();
    let output = oracle_command(folder)
        .args(arguments)
        .env("GIT_TRACE2_EVENT", &trace)
        .envs(more.iter().map(|(name, value)| (name, value)))
        .output()
        .unwrap();
    let mut marks = Marks { end: begun.elapsed().as_secs_f64(), ..Marks::default() };
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut start = None;
    for line in std::fs::read_to_string(&trace).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        let time = event["time"].as_str().unwrap();
        // (`...T12:34:56.123456Z`: no measurement goes over midnight)
        let clock: Vec<f64> = time[11..time.len() - 1].split(':').map(|part| part.parse().unwrap()).collect();
        let at = clock[0] * 3600.0 + clock[1] * 60.0 + clock[2];
        let since = at - *start.get_or_insert(at);
        let (kind, label) = (event["event"].as_str().unwrap(), event["label"].as_str().unwrap_or(""));
        match (kind, label) {
            ("region_enter", "Receiving objects") => marks.first = Some(since),
            ("region_leave", "Receiving objects") => marks.received = Some(since),
            ("region_leave", "Resolving deltas") => marks.resolved = Some(since),
            ("region_enter", "Updating files") => marks.files = Some(since),
            _ => {}
        }
    }
    marks
}

/// What the engine does in `body`, marked by its progress.
fn marked(body: impl FnOnce(&dyn Fn(Progress))) -> Marks {
    let begun = Instant::now();
    let marks = RefCell::new(Marks::default());
    let progress = |progress: Progress| {
        let (now, mut marks) = (Some(begun.elapsed().as_secs_f64()), marks.borrow_mut());
        match progress.phase.as_str() {
            "Receiving objects" if progress.completed.unwrap_or(0) > 0 => {
                marks.first = marks.first.or(now);
                marks.received = now;
            }
            "Resolving deltas" if !progress.is_remote => marks.resolved = now,
            "Updating files" => marks.files = marks.files.or(now),
            _ => {}
        }
    };
    body(&progress);
    let mut marks = marks.into_inner();
    marks.end = begun.elapsed().as_secs_f64();
    marks
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split(' ').next().unwrap_or_default().to_string()
}

fn show(repository: &str, way: &str, who: &str, runs: &[Marks]) {
    let mut line = format!("ROUTES|{repository:<6}|{way:<8}|{who:<6}");
    for part in 0..6 {
        let mut values: Vec<f64> = runs.iter().map(|marks| marks.parts()[part]).collect();
        values.sort_by(f64::total_cmp);
        line.push_str(&format!("|{:>8.3}", values[values.len() / 2]));
        if part == 5 {
            line.push_str(&format!(" ({:.3}-{:.3})", values[0], values[values.len() - 1]));
        }
    }
    println!("{line}|load {}", load());
}

/// For Git: the system's certificates and `cert`. It has to read them and to check the server's, as the engine does; that is
/// about 35 ms of the first https connection of a process.
fn trusted(scratch: &Scratch, cert: &Path) -> String {
    let all = scratch.path("trusted.pem");
    let mut text = std::fs::read_to_string("/etc/ssl/certs/ca-certificates.crt").unwrap_or_default();
    text.push_str(&std::fs::read_to_string(cert).unwrap());
    std::fs::write(&all, text).unwrap();
    all.to_string_lossy().into_owned()
}

/// A copy of `from` that a server serves under `name`.
fn serve(root: &Path, from: &Path, name: &str) {
    let to = root.join(format!("{name}.git"));
    let output =
        std::process::Command::new("cp").args(["-r".as_ref(), from.as_os_str(), to.as_os_str()]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    run_git(&to, &["config", "http.receivepack", "true"]);
}

#[test]
#[ignore = "a measurement"]
fn where_the_time_of_a_clone_goes() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let Some(from) = std::env::var_os("SGD_ROUTES_FROM") else {
        println!("nothing was asked for");
        return;
    };
    let rounds: usize = std::env::var("SGD_ROUTES_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(3);
    let wanted =
        std::env::var("SGD_ROUTES").unwrap_or_else(|_| "path,file,http,https,ssh,fetch,push,push-ssh,push-file".into());
    let _serial = serial();
    let servers = &init().servers;
    let scratch = Scratch::new("routes");
    let (cert, key, der) = harness::certificate("routes-tls");
    let https = harness::backend("routes", &["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    let engine = Git::native(engine_variables());
    engine.trust_certificate("127.0.0.1", https.port, &std::fs::read(&der).unwrap());
    let ssh_home = init().root.join("home/.ssh");
    std::fs::create_dir_all(&ssh_home).unwrap();
    let host = servers.host_public_key(false);
    std::fs::write(ssh_home.join("known_hosts"), format!("[127.0.0.1]:{} {host}\n", servers.ssh_ed25519.port)).unwrap();
    let profile = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(servers.keys.ed25519.to_string_lossy().into_owned()),
    };
    let quiet = vec![
        ("GIT_SSL_CAINFO", trusted(&scratch, &cert)),
        (
            "GIT_SSH_COMMAND",
            format!(
                "'{}' -F none -i '{}' -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile='{}'",
                init().ssh.as_ref().expect("ssh").display(),
                servers.keys.ed25519.display(),
                scratch.path("known-by-ssh").display()
            ),
        ),
    ];
    println!("ROUTES|repo  |way     |who   | waiting| receive|deltas  |between |files   |all");
    for from in std::env::split_paths(&from) {
        let name = from.file_stem().unwrap().to_str().unwrap().to_string();
        for root in [&servers.http.root, &https.root, &servers.ssh_ed25519.root] {
            serve(root, &from, &name);
        }
        let folder: PathBuf = servers.http.root.join(format!("{name}.git"));
        for way in ["path", "file", "http", "https", "ssh"] {
            if !wanted.split(',').any(|other| other == way) {
                continue;
            }
            let address = match way {
                "path" => folder.display().to_string(),
                "file" => format!("file://{}", folder.display()),
                "http" => format!("http://127.0.0.1:{}/{name}.git", servers.http.port),
                "https" => format!("https://127.0.0.1:{}/{name}.git", https.port),
                _ => format!("ssh://git@127.0.0.1:{}/{name}.git", servers.ssh_ed25519.port),
            };
            let authentication = (way == "ssh").then_some(&profile);
            let to = scratch.path("to");
            let mut runs = [Vec::new(), Vec::new()];
            for round in 0..=rounds {
                for turn in 0..2 {
                    let who = (round + turn) % 2;
                    let took = if who == 0 {
                        traced(&scratch.dir, &["clone", "--progress", &address, to.to_str().unwrap()], &quiet)
                    } else {
                        marked(|progress| {
                            let cancel = Cancel::new();
                            engine
                                .clone_repository_with_progress(&address, &to, Some(progress), &cancel, authentication)
                                .unwrap();
                        })
                    };
                    // (the first round fills the caches)
                    if round > 0 {
                        runs[who].push(took);
                    }
                    remove_all(&to);
                }
            }
            show(&name, way, "git", &runs[0]);
            show(&name, way, "engine", &runs[1]);
        }
        let address = format!("http://127.0.0.1:{}/{name}.git", servers.http.port);
        if wanted.contains("fetch") {
            let mut runs = [Vec::new(), Vec::new()];
            for round in 0..=rounds {
                for turn in 0..2 {
                    let (who, to) = ((round + turn) % 2, scratch.path("fetching"));
                    std::fs::create_dir_all(&to).unwrap();
                    run_git(&to, &["init", "--quiet"]);
                    run_git(&to, &["remote", "add", "origin", &address]);
                    let location = engine.open(&to).unwrap();
                    let took = if who == 0 {
                        traced(&to, &["fetch", "--progress", "origin"], &quiet)
                    } else {
                        marked(|progress| {
                            engine.fetch_with_progress(&location, Some(progress), &Cancel::new(), None).unwrap()
                        })
                    };
                    if round > 0 {
                        runs[who].push(took);
                    }
                    remove_all(&to);
                }
            }
            show(&name, "fetch", "git", &runs[0]);
            show(&name, "fetch", "engine", &runs[1]);
        }
        for way in ["push", "push-ssh", "push-file"] {
            if !wanted.split(',').any(|other| other == way) {
                continue;
            }
            let work = scratch.path("pushing");
            // loose objects, as after the commit of so many files
            std::fs::create_dir_all(&work).unwrap();
            run_git(&work, &["init", "--quiet"]);
            for pack in std::fs::read_dir(folder.join("objects/pack")).unwrap() {
                let pack = pack.unwrap().path();
                if pack.extension().is_some_and(|kind| kind == "pack") {
                    let input = std::fs::File::open(&pack).unwrap();
                    let done = oracle_command(&work).args(["unpack-objects", "-q"]).stdin(input).status().unwrap();
                    assert!(done.success());
                }
            }
            run_git(&work, &["update-ref", "refs/heads/main", &run_git(&folder, &["rev-parse", "main"])]);
            run_git(&work, &["remote", "add", "origin", &address]);
            let mut runs = [Vec::new(), Vec::new()];
            let location = engine.open(&work).unwrap();
            for round in 0..=rounds {
                for turn in 0..2 {
                    let who = (round + turn) % 2;
                    let server = if way == "push-ssh" { &servers.ssh_ed25519 } else { &servers.http };
                    let bare = server.bare("pushed");
                    run_git(&bare, &["config", "http.receivepack", "true"]);
                    let to = match way {
                        "push" => format!("http://127.0.0.1:{}/pushed.git", server.port),
                        "push-ssh" => format!("ssh://git@127.0.0.1:{}/pushed.git", server.port),
                        _ => format!("file://{}", bare.display()),
                    };
                    let by_profile = std::collections::HashMap::from([("origin".to_string(), profile.clone())]);
                    let profiles = (way == "push-ssh").then_some(&by_profile);
                    // (every push is the first one: what the one before saved goes)
                    run_git(&work, &["remote", "remove", "origin"]);
                    run_git(&work, &["remote", "add", "origin", &to]);
                    let took = if who == 0 {
                        traced(&work, &["push", "--progress", "origin", "main"], &quiet)
                    } else {
                        marked(|_| engine.push(&location, "main", Some("origin"), profiles).unwrap())
                    };
                    if round > 0 {
                        runs[who].push(took);
                    }
                }
            }
            show(&name, way, "git", &runs[0]);
            show(&name, way, "engine", &runs[1]);
            remove_all(&work);
        }
        for root in [&servers.http.root, &https.root, &servers.ssh_ed25519.root] {
            remove_all(&root.join(format!("{name}.git")));
        }
    }
    for line in std::fs::read_to_string(format!("{}.uploads", servers.http.log.display())).unwrap_or_default().lines() {
        println!("UPLOAD|{line}");
    }
}

/// One push by the engine, in a process of its own, for [`where_the_time_of_a_push_goes`]: this build of the program, or another.
#[test]
#[ignore = "one push for the measurement"]
fn one_push() {
    let value = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let Some(work) = value("SGD_ONE_PUSH") else {
        println!("nothing was asked for");
        return;
    };
    let engine = Git::native(Vec::new());
    if let (Some(der), Some(port)) = (value("SGD_ONE_DER"), value("SGD_ONE_PORT")) {
        engine.trust_certificate("127.0.0.1", port.parse().unwrap(), &std::fs::read(der).unwrap());
    }
    let profiles = value("SGD_ONE_KEY").map(|key| {
        let kind = GitAuthenticationKind::OpenSshKey;
        let profile = GitAuthentication { kind, client_path: None, key_path: Some(key) };
        std::collections::HashMap::from([("origin".to_string(), profile)])
    });
    let location = engine.open(Path::new(&work)).unwrap();
    let begun = Instant::now();
    engine.push(&location, "main", Some("origin"), profiles.as_ref()).unwrap();
    let took = begun.elapsed().as_secs_f64();
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap_or("0").trim().to_string();
    println!("PUSHED {took:.4} {}", peak.split(' ').next().unwrap());
}

/// One push, fetch or clone (`SGD_ONE_DO`; the clone from `SGD_ONE_URL`) by the engine, in a process of its own, for a script that
/// watches the line between it and a server. `SGD_ONE_PUSH` is the repository, or the folder of the clone.
#[test]
#[ignore = "one transfer for the measurement"]
fn one_transfer() {
    let value = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(work), Some(what)) = (value("SGD_ONE_PUSH"), value("SGD_ONE_DO")) else {
        println!("nothing was asked for");
        return;
    };
    let engine = Git::native(Vec::new());
    if let (Some(der), Some(port)) = (value("SGD_ONE_DER"), value("SGD_ONE_PORT")) {
        engine.trust_certificate("127.0.0.1", port.parse().unwrap(), &std::fs::read(der).unwrap());
    }
    let (work, cancel) = (Path::new(&work), Cancel::new());
    let took = if what == "clone" {
        let begun = Instant::now();
        engine.clone_repository(&value("SGD_ONE_URL").unwrap(), work, &cancel, None).unwrap();
        begun.elapsed()
    } else {
        let location = engine.open(work).unwrap();
        let begun = Instant::now();
        match what.as_str() {
            "push" => engine.push(&location, "main", Some("origin"), None).unwrap(),
            "fetch" => engine.fetch(&location, &cancel, None).unwrap(),
            other => panic!("{other}"),
        }
        begun.elapsed()
    };
    println!("PUSHED {:.4} 0", took.as_secs_f64());
}

/// A line of `delay` each way before the server at `port`, however much is on its way: the port to speak to.
fn slow_line(port: u16, delay: std::time::Duration) -> u16 {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    fn one_way(mut from: TcpStream, mut to: TcpStream, delay: std::time::Duration) {
        let (sender, receiver) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
        std::thread::spawn(move || {
            let mut bytes = vec![0; 65536];
            while let Ok(read) = from.read(&mut bytes) {
                if sender.send((Instant::now() + delay, bytes[..read].to_vec())).is_err() || read == 0 {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for (when, bytes) in receiver {
                std::thread::sleep(when.saturating_duration_since(Instant::now()));
                if bytes.is_empty() || to.write_all(&bytes).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(Shutdown::Write);
        });
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let Ok(server) = TcpStream::connect(("127.0.0.1", port)) else { continue };
            client.set_nodelay(true).unwrap();
            server.set_nodelay(true).unwrap();
            one_way(client.try_clone().unwrap(), server.try_clone().unwrap(), delay);
            one_way(server, client, delay);
        }
    });
    here
}

/// A line to `port` that counts what goes to the server, and that takes at most `rate` bytes a second (0: as many as come):
/// its port, the bytes, and the parts they came in.
fn counting_line(port: u16, rate: u64) -> (u16, std::sync::Arc<[std::sync::atomic::AtomicU64; 2]>) {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let counted = count.clone();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let Ok(server) = TcpStream::connect(("127.0.0.1", port)) else { continue };
            for (mut from, mut to, rate, count) in [
                (client.try_clone().unwrap(), server.try_clone().unwrap(), rate, Some(counted.clone())),
                (server, client, 0, None),
            ] {
                to.set_nodelay(true).unwrap();
                std::thread::spawn(move || {
                    let mut bytes = vec![0; if rate == 0 { 65536 } else { 4096 }];
                    while let Ok(read) = from.read(&mut bytes) {
                        if let Some(count) = &count {
                            count[0].fetch_add(read as u64, SeqCst);
                            count[1].fetch_add(1, SeqCst);
                        }
                        if rate > 0 {
                            std::thread::sleep(std::time::Duration::from_secs_f64(read as f64 / rate as f64));
                        }
                        if read == 0 || to.write_all(&bytes[..read]).is_err() {
                            break;
                        }
                    }
                    let _ = to.shutdown(Shutdown::Write);
                });
            }
        }
    });
    (here, count)
}

/// Sets `origin` of `work` for one of the ways: "ssh" (with a key the app was given), "own ssh" (`core.sshCommand`), "http",
/// "http in pieces" (`http.postBuffer = 1`) or "folder". The sign-in for it, if it needs one.
fn push_goes_over(
    scratch: &Scratch,
    work: &Path,
    way: &str,
    port: u16,
    bare: &Path,
) -> Option<std::collections::HashMap<String, GitAuthentication>> {
    let servers = &init().servers;
    let ssh_home = init().root.join("home/.ssh");
    std::fs::create_dir_all(&ssh_home).unwrap();
    let host = servers.host_public_key(false);
    std::fs::write(ssh_home.join("known_hosts"), format!("[127.0.0.1]:{port} {host}\n")).unwrap();
    let key = servers.keys.ed25519.to_string_lossy().into_owned();
    let command = format!(
        "'{}' -F none -i '{key}' -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile='{}'",
        init().ssh.as_ref().expect("ssh").display(),
        scratch.path("known-by-ssh").display()
    );
    let name = bare.file_name().unwrap().to_str().unwrap();
    let to = match way {
        "ssh" | "own ssh" => format!("ssh://git@127.0.0.1:{port}/{name}"),
        "folder" => bare.to_str().unwrap().to_string(),
        _ => format!("http://127.0.0.1:{port}/{name}"),
    };
    let _ = harness::try_git(work, &["remote", "remove", "origin"]);
    run_git(work, &["remote", "add", "origin", &to]);
    run_git(work, &["config", "http.postBuffer", if way.starts_with("http in pieces") { "1" } else { "1048576" }]);
    run_git(work, &["config", "core.sshCommand", &command]);
    if way != "own ssh" {
        run_git(work, &["config", "--unset", "core.sshCommand"]);
    }
    (way == "ssh").then(|| {
        let kind = GitAuthenticationKind::OpenSshKey;
        let profile = GitAuthentication { kind, client_path: None, key_path: Some(key) };
        std::collections::HashMap::from([("origin".to_string(), profile)])
    })
}

/// The first report of a push with numbers comes before the first byte of the pack. A small pack is one write, so a cancel at a
/// report after that write came when the push was already on its way, and could only be told as "may have arrived". Over http
/// with `http.postBuffer = 1` the request is out by then with the list of references, and the answer stays the careful one. With
/// WinHTTP a list of up to 4 KB waits for the first of the pack, and only the head of the request is out: nothing of the push. A
/// longer list goes out at once there, too, so the last row has one.
#[test]
fn a_cancel_at_the_first_number_leaves_the_remote_as_it_was() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    let servers = &init().servers;
    let scratch = Scratch::new("first-number");
    let work = scratch.path("work");
    std::fs::create_dir_all(&work).unwrap();
    run_git(&work, &["init", "--quiet"]);
    harness::commit_bulk(&work, "old", 3, 400, "what is there");
    let before = run_git(&work, &["rev-parse", "HEAD"]);
    harness::commit_bulk(&work, "new", 5, 400, "new files");
    let after = run_git(&work, &["rev-parse", "HEAD"]);
    const LONG: &str = "http in pieces, with many tags";
    for way in ["ssh", "own ssh", "http", "http in pieces", LONG] {
        let tags = if way == LONG { 200 } else { 0 };
        if tags > 0 {
            add_tags(&work, tags);
            run_git(&work, &["config", "push.followTags", "true"]);
        }
        let server = if way.ends_with("ssh") { &servers.ssh_ed25519 } else { &servers.http };
        let bare = server.bare("first-number");
        run_git(&bare, &["config", "http.receivepack", "true"]);
        run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), &format!("{}:refs/heads/main", before.trim())]);
        let profiles = push_goes_over(&scratch, &work, way, server.port, &bare);
        let engine = Git::native(Vec::new());
        let location = engine.open(&work).unwrap();
        for stops in [true, false] {
            let (cancel, numbers) = (Cancel::new(), RefCell::new(Vec::new()));
            let progress = |report: Progress| {
                if report.phase == "Writing objects"
                    && let (Some(done), Some(all)) = (report.completed, report.total)
                {
                    numbers.borrow_mut().push((done, all));
                    if stops {
                        cancel.cancel();
                    }
                }
            };
            let profiles = profiles.as_ref();
            let ended =
                engine.push_with_progress(&location, "main", Some("origin"), Some(&progress), &cancel, profiles);
            let numbers = numbers.into_inner();
            assert!(matches!(numbers.first(), Some((0, all)) if *all > 0), "{way}: {numbers:?}");
            if !stops {
                ended.unwrap();
                assert_eq!(run_git(&bare, &["rev-parse", "main"]), after, "{way}");
                assert_eq!(run_git(&bare, &["tag"]).lines().count(), tags, "{way}");
                assert!(numbers.last().is_some_and(|(done, all)| done == all), "{way}: {numbers:?}");
                continue;
            }
            assert_eq!(numbers.len(), 1, "{way}: {numbers:?}");
            let error = ended.expect_err(way);
            if way == LONG || (way == "http in pieces" && !cfg!(windows)) {
                let end = sgd_core::push_unsure(&error).map(|unsure| &unsure.end);
                assert_eq!(end, Some(&sgd_core::PushEnd::Cancelled), "{way}: {error:#}");
            } else {
                assert!(sgd_core::is_cancelled(&error), "{way}: {error:#}");
            }
            // (nor does it get there later)
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert_eq!(run_git(&bare, &["rev-parse", "main"]), before, "{way}");
            assert_eq!(run_git(&bare, &["tag"]), "", "{way}");
        }
    }
}

/// `count` tags at HEAD, each an object, so that `push.followTags` takes them along.
fn add_tags(work: &Path, count: usize) {
    use std::io::Write as _;
    let mut tags = String::new();
    for number in 0..count {
        tags.push_str(&format!(
            "tag with-the-push-{number}\nfrom HEAD\ntagger A <a@example.test> 1700000000 +0000\ndata 0\n\n"
        ));
    }
    let mut import = harness::oracle_command(work);
    let mut import = import.args(["fast-import", "--quiet"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
    import.stdin.take().unwrap().write_all(tags.as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
    assert_eq!(run_git(work, &["tag"]).lines().count(), count);
}

/// How late a cancel is seen that comes with the first "Writing objects" with numbers: milliseconds until the push has ended, and
/// how many bytes the line took after it. With `SGD_LATE_RATE`, no cancel: how the reports move on a line of so many bytes a
/// second (0: as fast as it can); with `SGD_LATE_STILL` milliseconds as well, a cancel comes once no report came for so long, and
/// what it took to end is told. For a push of one small commit and of all of `SGD_PUSH_FROM`, over each way.
#[test]
#[ignore = "a measurement"]
fn how_late_a_cancel_is_seen() {
    use std::sync::atomic::Ordering::SeqCst;
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let servers = &init().servers;
    let scratch = Scratch::new("late-cancel");
    let base = scratch.path("base");
    std::fs::create_dir_all(&base).unwrap();
    run_git(&base, &["init", "--quiet"]);
    harness::commit_bulk(&base, "old", 20, 400, "what is there");
    let small = scratch.path("small");
    run_git(&scratch.dir, &["clone", "--quiet", "--no-local", base.to_str().unwrap(), small.to_str().unwrap()]);
    harness::commit_bulk(&small, "new", 5, 400, "new files");
    let mut cases = vec![("small".to_string(), small, Some(base))];
    for from in std::env::var_os("SGD_PUSH_FROM").iter().flat_map(std::env::split_paths) {
        let work = scratch.path("all");
        std::fs::create_dir_all(&work).unwrap();
        run_git(&work, &["init", "--quiet"]);
        run_git(&work, &["fetch", "--quiet", "--update-head-ok", from.to_str().unwrap(), "main:refs/heads/main"]);
        cases.push(("large".into(), work, None));
    }
    let rate: Option<u64> = std::env::var("SGD_LATE_RATE").ok().and_then(|rate| rate.parse().ok());
    let still =
        std::env::var("SGD_LATE_STILL").ok().and_then(|still| still.parse().ok()).map(std::time::Duration::from_millis);
    for (name, work, before) in &cases {
        for way in ["ssh", "own ssh", "http", "http in pieces", "folder"] {
            if std::env::var("SGD_LATE_WAY").is_ok_and(|only| only != way) {
                continue;
            }
            let server = if way.ends_with("ssh") { &servers.ssh_ed25519 } else { &servers.http };
            let (port, count) = counting_line(server.port, rate.unwrap_or(0));
            let bare = server.bare("late");
            run_git(&bare, &["config", "http.receivepack", "true"]);
            if let Some(before) = before {
                run_git(before, &["push", "--quiet", bare.to_str().unwrap(), "HEAD:refs/heads/main"]);
            }
            let profiles = push_goes_over(&scratch, work, way, port, &bare);
            let engine = Git::native(Vec::new());
            let location = engine.open(work).unwrap();
            let (cancel, at) = (Cancel::new(), RefCell::new(None));
            let (reports, begun) = (RefCell::new(Vec::new()), Instant::now());
            let last_report = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
            let is_over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let watcher = still.map(|still| {
                let (last_report, is_over, cancel) = (last_report.clone(), is_over.clone(), cancel.clone());
                std::thread::spawn(move || {
                    while !is_over.load(SeqCst) {
                        if last_report.lock().unwrap().is_some_and(|last| last.elapsed() >= still) {
                            cancel.cancel();
                            return Some(Instant::now());
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    None
                })
            });
            let progress = |report: Progress| {
                if report.phase != "Writing objects" || report.total.is_none() {
                    return;
                }
                reports.borrow_mut().push((begun.elapsed().as_millis(), report.completed.unwrap_or(0)));
                *last_report.lock().unwrap() = Some(Instant::now());
                if rate.is_none() && at.borrow().is_none() {
                    // (what was written is through the line before it is looked at)
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    *at.borrow_mut() = Some((Instant::now(), count[0].load(SeqCst), report.completed, report.total));
                    cancel.cancel();
                }
            };
            let profiles = profiles.as_ref();
            let ended =
                engine.push_with_progress(&location, "main", Some("origin"), Some(&progress), &cancel, profiles);
            let took = at.borrow().map(|at| at.0.elapsed().as_millis());
            let (all, ended_at) = (begun.elapsed().as_millis(), Instant::now());
            is_over.store(true, SeqCst);
            let in_a_gap = watcher.and_then(|watcher| watcher.join().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(200));
            let end = match &ended {
                Ok(()) => "arrived".to_string(),
                Err(error) if sgd_core::is_cancelled(error) => "cancelled, nothing sent".into(),
                Err(error) => sgd_core::push_unsure(error)
                    .map_or_else(|| format!("{error:#}"), |unsure| format!("cancelled, unsure: {:?}", unsure.end)),
            };
            if let (Some((_, bytes, done, of)), Some(took)) = (*at.borrow(), took) {
                println!(
                    "LATE|{name:<5}|{way:<14}|at {}/{} objects|{took:>6} ms|{:>10} bytes after it|{end}",
                    done.unwrap_or(0),
                    of.unwrap_or(0),
                    count[0].load(SeqCst) - bytes
                );
                continue;
            }
            if let Some(at) = in_a_gap {
                let took = ended_at.duration_since(at).as_millis();
                let (when, done) = reports.borrow().last().copied().unwrap_or_default();
                println!(
                    "STILL|{name:<5}|{way:<14}|ended {took} ms after the cancel|last report at {when} ms with {done} objects written|all {all} ms|{end}"
                );
                continue;
            }
            let reports = reports.borrow();
            let mut moved = vec![0];
            let mut last = -1;
            for (when, done) in reports.iter().filter(|report| report.1 > 0) {
                if *done != last {
                    moved.push(*when);
                    last = *done;
                }
            }
            let still = moved.windows(2).map(|two| two[1] - two[0]).max().unwrap_or(0);
            println!(
                "STEPS|{name:<5}|{way:<14}|{} reports, {} that move|longest without one {still} ms|all {all} ms|{} bytes in {} parts|{end}",
                reports.len(),
                moved.len() - 1,
                count[0].load(SeqCst),
                count[1].load(SeqCst)
            );
        }
    }
}

/// The descriptor that most bytes were written to, in a trace of `strace -f`: calls, bytes.
fn writes(trace: &Path) -> (usize, usize) {
    let mut sums = std::collections::HashMap::<(String, String), (usize, usize)>::new();
    for line in String::from_utf8_lossy(&std::fs::read(trace).unwrap_or_default()).lines() {
        let Some((process, rest)) = line.split_once(' ') else { continue };
        let Some((descriptor, result)) = rest
            .split_once('(')
            .and_then(|(_, rest)| Some((rest.split(',').next()?, rest.rsplit_once("= ")?.1.parse::<usize>().ok()?)))
        else {
            continue;
        };
        let sum = sums.entry((process.to_string(), descriptor.to_string())).or_default();
        *sum = (sum.0 + 1, sum.1 + result);
    }
    sums.into_values().max_by_key(|sum| sum.1).unwrap_or_default()
}

/// Pushes of 1 and 100 objects to a repository that has the rest, and of all of `SGD_PUSH_FROM` (bare repositories) to an empty
/// one, by Git, by this build and, with `SGD_PUSH_OTHER=<this program of another build>`, by that one, in turns. The objects are
/// loose or in one pack (`SGD_PUSH_KINDS`); `SGD_PUSH_WAYS` (http,https,ssh,file), `SGD_PUSH_DELAYS` (milliseconds each way: 0),
/// `SGD_PUSH_ROUNDS` (5). With `SGD_PUSH_ONTO=<repository>` only its branch `one` goes, to a server that has its branch `tip`.
/// Printed: median, least and most seconds, the engine's peak memory in MB, and, when `strace` is there, how many times the
/// line was written to, with how many bytes. The time of Git is that of its process, the engine's that of the call:
/// `start` is the time of `git --version` in the same turns, the median, to take off.
#[test]
#[ignore = "a measurement"]
fn where_the_time_of_a_push_goes() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let list = |name: &str, usual: &str| -> Vec<String> {
        let text = std::env::var(name).unwrap_or_else(|_| usual.into());
        text.split(',').filter(|word| !word.is_empty()).map(String::from).collect()
    };
    let rounds: usize = list("SGD_PUSH_ROUNDS", "5")[0].parse().unwrap();
    let other = std::env::var_os("SGD_PUSH_OTHER");
    let _serial = serial();
    let servers = &init().servers;
    let scratch = Scratch::new("push-costs");
    let (cert, key, der) = harness::certificate("push-tls");
    let https = harness::backend("push", &["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    let ssh_home = init().root.join("home/.ssh");
    std::fs::create_dir_all(&ssh_home).unwrap();
    let ssh_key = servers.keys.ed25519.to_string_lossy().into_owned();
    let ssh_command = format!(
        "'{}' -F none -i '{ssh_key}' -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile='{}'",
        init().ssh.as_ref().expect("ssh").display(),
        scratch.path("known-by-ssh").display()
    );

    // (name, the repository to push from, what the server has before)
    let mut cases = Vec::new();
    let base = scratch.path("base");
    std::fs::create_dir_all(&base).unwrap();
    run_git(&base, &["init", "--quiet"]);
    harness::commit_bulk(&base, "old", 200, 400, "what is there");
    for (name, files) in [("1", 0), ("100", 98)] {
        let work = scratch.path(name);
        run_git(&scratch.dir, &["clone", "--quiet", "--no-local", base.to_str().unwrap(), work.to_str().unwrap()]);
        if files == 0 {
            run_git(&work, &["commit", "--quiet", "--allow-empty", "-m", "nothing changed"]);
        } else {
            harness::commit_bulk(&work, "new", files, 400, "new files");
        }
        cases.push((name.to_string(), work, Some(base.clone())));
    }
    for from in std::env::var_os("SGD_PUSH_FROM").iter().flat_map(std::env::split_paths) {
        let name = from.file_stem().unwrap().to_str().unwrap().to_string();
        let work = scratch.path(&format!("all-{name}"));
        std::fs::create_dir_all(&work).unwrap();
        run_git(&work, &["init", "--quiet"]);
        run_git(&work, &["fetch", "--quiet", "--update-head-ok", from.to_str().unwrap(), "main:refs/heads/main"]);
        cases.push((name, work, None));
    }

    // a repository with the branches `tip`, which the server has, and `one`, which goes: only this case then
    if let Some(from) = std::env::var_os("SGD_PUSH_ONTO") {
        cases.clear();
        let (there, work) = (scratch.path("there"), scratch.path("one"));
        for (branch, to) in [("tip", &there), ("one", &work)] {
            let from = from.to_str().unwrap();
            run_git(
                &scratch.dir,
                &["clone", "--quiet", "--no-checkout", "--single-branch", "-b", branch, from, to.to_str().unwrap()],
            );
            run_git(to, &["branch", "-M", "main"]);
        }
        cases.push(("one".to_string(), work, Some(there)));
    }

    println!("{}", run_git(&base, &["--version"]));
    println!(
        "PUSH|objects|kind  |way  |delay|who   |  median (least-most)      |start|peak MB|writes|bytes a write|load"
    );
    for kind in list("SGD_PUSH_KINDS", "loose,packed") {
        for (name, work, before) in &cases {
            if kind == "packed" {
                run_git(work, &["repack", "-a", "-d", "-q"]);
            } else {
                let packs = scratch.path("packs");
                std::fs::rename(work.join(".git/objects/pack"), &packs).unwrap();
                std::fs::create_dir_all(work.join(".git/objects/pack")).unwrap();
                for pack in std::fs::read_dir(&packs).unwrap().map(|pack| pack.unwrap().path()) {
                    if pack.extension().is_some_and(|kind| kind == "pack") {
                        let input = std::fs::File::open(&pack).unwrap();
                        let mut unpack = oracle_command(work);
                        assert!(unpack.args(["unpack-objects", "-q"]).stdin(input).status().unwrap().success());
                    }
                }
                remove_all(&packs);
            }
            for (way, delay) in list("SGD_PUSH_WAYS", "http,https,ssh,file")
                .iter()
                .flat_map(|way| list("SGD_PUSH_DELAYS", "0").into_iter().map(move |delay| (way.clone(), delay)))
            {
                let wait: u64 = delay.parse().unwrap();
                if way == "file" && wait > 0 {
                    continue;
                }
                let server = match way.as_str() {
                    "https" => &https,
                    "ssh" => &servers.ssh_ed25519,
                    _ => &servers.http,
                };
                let port = match wait {
                    0 => server.port,
                    _ => slow_line(server.port, std::time::Duration::from_millis(wait)),
                };
                let host = servers.host_public_key(false);
                std::fs::write(ssh_home.join("known_hosts"), format!("[127.0.0.1]:{port} {host}\n")).unwrap();
                let who = if other.is_some() { vec!["git", "this", "other"] } else { vec!["git", "this"] };
                let mut runs = vec![Vec::new(); who.len()];
                let mut counted = vec![(0, 0); who.len()];
                let mut starts = Vec::new();
                // (the first round fills the caches, the last one counts the writes and is not timed)
                for round in 0..=rounds + 1 {
                    let begun = Instant::now();
                    assert!(oracle_command(work).arg("--version").output().unwrap().status.success());
                    starts.push(begun.elapsed().as_secs_f64());
                    for turn in 0..who.len() {
                        let one = (round + turn) % who.len();
                        let bare = server.bare("pushed");
                        run_git(&bare, &["config", "http.receivepack", "true"]);
                        if let Some(before) = before {
                            run_git(before, &["push", "--quiet", bare.to_str().unwrap(), "HEAD:refs/heads/main"]);
                        }
                        let to = match way.as_str() {
                            "ssh" => format!("ssh://git@127.0.0.1:{port}/pushed.git"),
                            "file" => format!("file://{}", bare.display()),
                            _ => format!("{way}://127.0.0.1:{port}/pushed.git"),
                        };
                        let _ = harness::try_git(work, &["remote", "remove", "origin"]);
                        run_git(work, &["remote", "add", "origin", &to]);
                        let trace = scratch.path("trace");
                        let program: PathBuf = match who[one] {
                            "git" => harness::oracle_command(work).get_program().into(),
                            "other" => other.clone().unwrap().into(),
                            _ => std::env::current_exe().unwrap(),
                        };
                        let mut command = oracle_command(work);
                        if round > rounds {
                            let mut strace = std::process::Command::new("strace");
                            strace.current_dir(work);
                            for (name, value) in command.get_envs() {
                                value.map(|value| strace.env(name, value));
                            }
                            let calls = "trace=write,writev,sendto,sendmsg";
                            strace.args(["-f", "-qq", "-s", "0", "-e", calls, "-e", "signal=none", "-o"]).arg(&trace);
                            strace.arg(&program);
                            command = strace;
                        } else if who[one] != "git" {
                            let mut plain = std::process::Command::new(&program);
                            plain.current_dir(work);
                            command = plain;
                        }
                        if who[one] == "git" {
                            command.args(["push", "--quiet", "origin", "main"]);
                            command
                                .env("GIT_SSL_CAINFO", trusted(&scratch, &cert))
                                .env("GIT_SSH_COMMAND", &ssh_command);
                        } else {
                            command.args(["--ignored", "--exact", "one_push", "--nocapture"]).env("SGD_ONE_PUSH", work);
                            command.env("SGD_ONE_PORT", port.to_string());
                            command.env("SGD_ONE_DER", if way == "https" { der.as_os_str() } else { "".as_ref() });
                            command.env("SGD_ONE_KEY", if way == "ssh" { ssh_key.as_str() } else { "" });
                        }
                        let begun = Instant::now();
                        let output = match command.output() {
                            Err(_) if round > rounds => continue,
                            output => output.unwrap(),
                        };
                        let mut took = begun.elapsed().as_secs_f64();
                        let (out, err) =
                            (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
                        assert!(output.status.success(), "{} {way}: {out}{err}", who[one]);
                        assert_eq!(run_git(&bare, &["rev-parse", "main"]), run_git(work, &["rev-parse", "main"]));
                        let mut peak = 0.0;
                        if who[one] != "git" {
                            let said: Vec<&str> =
                                out.lines().find_map(|line| line.split_once("PUSHED ")).unwrap().1.split(' ').collect();
                            took = said[0].parse().unwrap();
                            peak = said[1].parse::<f64>().unwrap() / 1024.0;
                        }
                        if round > rounds {
                            counted[one] = writes(&trace);
                            let _ = std::fs::remove_file(&trace);
                            assert_eq!(run_git(&bare, &["fsck", "--full", "--strict"]), "");
                        } else if round > 0 {
                            runs[one].push((took, peak));
                        }
                    }
                }
                starts.sort_by(f64::total_cmp);
                for (one, runs) in runs.iter_mut().enumerate() {
                    runs.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let peak = runs.iter().map(|run| run.1).fold(0.0, f64::max);
                    let (calls, bytes) = counted[one];
                    println!(
                        "PUSH|{name:<7}|{kind:<6}|{way:<5}|{delay:>5}|{:<6}|{:>8.3} ({:.3}-{:.3})|{:.3}|{peak:>7.0}|{calls:>6}|{:>8}|{}",
                        who[one],
                        runs[runs.len() / 2].0,
                        runs[0].0,
                        runs[runs.len() - 1].0,
                        if who[one] == "git" { starts[starts.len() / 2] } else { 0.0 },
                        bytes / calls.max(1),
                        load()
                    );
                }
            }
        }
    }
}
