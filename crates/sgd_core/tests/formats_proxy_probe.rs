//! WIP probe: which proxy settings end in a direct connection. It prints and asserts nothing. The line `[127.1]` comes
//! before the value it belongs to. At 127.0.0.1 WinHTTP never uses a proxy, so "requests at the server 1" proves nothing
//! there; at 127.1 it does, and "could not be resolved" means that the target was looked up instead of the proxy.
//! To be replaced by the twin of the proxy commit (artifacts/nogit/design/F5-network-formats.md, section 7).
#![cfg(windows)]
#[path = "native_transport/harness.rs"]
mod harness;
use harness::{Scratch, commit, init, run_git, serial, try_git};
use sgd_core::{Cancel, Git};

#[test]
#[ignore = "a probe: prints what each value does; needs SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1"]
fn what_each_proxy_setting_does() {
    assert!(harness::enabled());
    let _serial = serial();
    init();
    let server = harness::backend("proxyprobe", &[]);
    let scratch = Scratch::new("proxy_probe");
    let bare = server.bare("a");
    let seed = scratch.work("seed");
    commit(&seed, "b.txt", "b\n", "two");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let work = scratch.path("clone");
    run_git(&scratch.dir, &["clone", "--quiet", &address, work.to_str().unwrap()]);
    let config = work.join(".git").join("config");
    let plain = std::fs::read(&config).unwrap();
    let values: [&[u8]; 21] = [
        b"http://a=b:1",
        b"http=127.0.0.1:1",
        b"http=127.0.0.1:1;https=127.0.0.1:1",
        b"http=127.0.0.1:1;https=127.0.0.1",
        b"http://127.0.0.1:1",
        b"127.0.0.1:1",
        b"https://127.0.0.1:1",
        b"socks5://127.0.0.1:1",
        b"socks5h://127.0.0.1:1",
        b"ftp://127.0.0.1:1",
        b"http://127.0.0.1:99999",
        b"http://127.0.0.1:x",
        b"http://",
        b"http://a b:1",
        b"http://a_b.example.invalid:1",
        b"http://a;b:1",
        b"http://[::1",
        b":1",
        b"http://127.0.0.1%00:1",
        b"http://pr\xf6xy.example.invalid:1",
        b"http://127.0.0.1:1\0x",
    ];
    for key in ["remote", "http"] {
        for value in values {
            let mut text = plain.clone();
            text.extend_from_slice(if key == "http" { b"[http]\n" } else { b"[remote \"origin\"]\n" });
            text.extend_from_slice(b"\tproxy = \"");
            text.extend_from_slice(value);
            text.extend_from_slice(b"\"\n");
            std::fs::write(&config, &text).unwrap();
            let far = String::from_utf8_lossy(&plain).replace("http://127.0.0.1:", "http://127.1:");
            let mut far = far.into_bytes();
            far.extend_from_slice(&text[plain.len()..]);
            std::fs::write(&config, &far).unwrap();
            let git = Git::native(harness::engine_variables());
            let elsewhere = match git.open(&work).and_then(|location| git.fetch(&location, &Cancel::new(), None)) {
                Ok(()) => "OK".to_string(),
                Err(error) => format!("{error:#}").replace('\n', " / "),
            };
            println!("[127.1] {}", elsewhere.chars().take(260).collect::<String>());
            std::fs::write(&config, &text).unwrap();
            let shown = value.escape_ascii().to_string();
            let before = server.log_lines().len();
            let git = Git::native(harness::engine_variables());
            let ours = match git.open(&work).and_then(|location| git.fetch(&location, &Cancel::new(), None)) {
                Ok(()) => "OK".to_string(),
                Err(error) => format!("{error:#}").replace('\n', " / "),
            };
            let reached = server.log_lines().len() - before;
            let before = server.log_lines().len();
            let (ok, said) = try_git(&work, &["fetch", "origin"]);
            let git_reached = server.log_lines().len() - before;
            println!(
                "{key}.proxy={shown}\n   ours: requests at the server {reached}; {}\n   git:  requests at the server {git_reached}; ok={ok} {}",
                ours.chars().take(260).collect::<String>(),
                said.replace('\n', " / ").chars().take(200).collect::<String>()
            );
        }
    }
}
