//! The G2 recheck's blockers about the network engine, as tests against odd servers (`native_transport/fixture_server.py`).
//! Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, no process started by the engine, a fake
//! credential store, nothing of the owner's credentials, SSH setup or certificate store.
//!
//! Each test was written to fail on the code the recheck looked at (`2bd99b4`) and to pass on the fix.
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, serial};
use sgd_core::{Cancel, Git, redirect_refused};
use std::path::PathBuf;
use std::process::Command;

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

fn engine() -> Git {
    init();
    Git::native(harness::engine_variables())
}

fn requests(server: &harness::Server) -> Vec<String> {
    server.log_lines().into_iter().filter(|line| line.starts_with("REQ ")).collect()
}

// ---- N1: a Location with a missing part -----------------------------------------------------------------------------

/// The engine as the child process of the redirect cases has it: an empty program folder and an empty global
/// configuration, so that nothing of the machine is read.
fn isolated_engine() -> Git {
    let empty = std::env::temp_dir().join(format!("simplegit-redirect-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    Git::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

/// The child of the redirect cases: clones the address in `SGD_REDIRECT_URL` and says how it ended. A crash is a missing
/// `END`, and the parent fails the case.
#[test]
fn redirect_child_runner() {
    let Some(url) = std::env::var("SGD_REDIRECT_URL").ok() else { return };
    let target = PathBuf::from(std::env::var("SGD_REDIRECT_TARGET").unwrap());
    let git = isolated_engine();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.clone_repository(&url, &target, &Cancel::new(), None)
    }));
    match result {
        Ok(Ok(_)) => println!("RESULT cloned"),
        Ok(Err(error)) => match redirect_refused(&error) {
            Some(refused) => println!("RESULT refused to={}", refused.to.escape_default()),
            None => println!("RESULT other {}", format!("{error:#}").replace('\n', " | ")),
        },
        Err(_) => println!("RESULT panic"),
    }
    println!("END");
}

/// N1. `git_net_url_apply_redirect` compared the host, scheme and port of the new address without looking whether they
/// were there; `Location: foo/bar`, an empty one, `https:///x` and `foo://h/x` left one of them NULL, and the process
/// ended with an access violation. A missing part is a refusal now, in the wording of every other refusal, and the text
/// of a location is shown without control characters and with a limit.
#[test]
fn a_location_with_a_missing_part_is_refused_and_never_ends_the_process() {
    gated!();
    let scratch = Scratch::new("recheck_redirect");
    let root = init().root.clone();
    let config = root.join("redirect-child.gitconfig");
    std::fs::write(&config, "").unwrap();
    let long = format!("https://127.0.0.1/{}", "a".repeat(5000));
    let cases: Vec<(&str, String)> = vec![
        ("no scheme", "foo/bar".to_string()),
        ("empty", String::new()),
        ("no host", "https:///x".to_string()),
        ("other scheme", "foo://h/x".to_string()),
        ("only a colon", ":".to_string()),
        ("very long", long),
        ("control characters", "https://127.0.0.1:1/x\u{1}\u{1b}[31my".to_string()),
    ];
    for (index, (name, location)) in cases.iter().enumerate() {
        let hex: String = location.bytes().map(|byte| format!("{byte:02x}")).collect();
        let server = harness::fixture(&format!("redirect-odd-{index}"), &["--mode", "redirect", "--to-hex", &hex]);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "redirect_child_runner", "--nocapture", "--test-threads=1"])
            .env("SGD_REDIRECT_URL", format!("http://127.0.0.1:{}/a.git", server.port))
            .env("SGD_REDIRECT_TARGET", scratch.path(&format!("clone-{index}")))
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run the child");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(text.contains("\nEND"), "{name}: the child did not end its work (status {:?}): {text}", output.status);
        assert!(output.status.success(), "{name}: the child failed: {text}");
        // (libtest prints "test name ... " in front of the first line of output)
        let result = text.find("RESULT ").map(|at| text[at..].lines().next().unwrap_or_default()).unwrap_or_default();
        // WinHTTP itself rejects a response whose header holds control characters ("invalid or unrecognized response"):
        // that never reaches the redirect rule, and is no crash either. The other transports reach the rule, and show the
        // address without the characters (checked below).
        let rejected_by_winhttp = *name == "control characters" && result.starts_with("RESULT other");
        assert!(result.starts_with("RESULT refused") || rejected_by_winhttp, "{name}: not a refusal: {result}");
        assert!(
            !result.contains("\\u{1}") && !result.contains("\\u{1b}"),
            "{name}: a control character is shown: {result}"
        );
        assert!(result.len() < 400, "{name}: the address is shown without a limit ({} bytes)", result.len());
        assert!(requests(&server).len() <= 1, "{name}: more than the first request was sent: {:?}", requests(&server));
    }
}
