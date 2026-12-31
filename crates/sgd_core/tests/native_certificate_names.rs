//! Which names of a certificate count for which address: `native_transport/certificate_names.py` asks the engine for each row of its
//! table, and a row says what Git 2.56.1 does. Here for Git's own requests (libgit2's client) and for large files (rustls), each in a
//! process of its own, as OpenSSL reads `SSL_CERT_FILE` once.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`. On Linux: Windows and macOS don't take the
//! authority of a test from a file, and the names are looked at by the same code on macOS, by Windows itself there.
#![cfg(target_os = "linux")]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, run_git, serial};
use sgd_core::{Cancel, Git, RepositoryLocation, untrusted_certificate};
use std::io::Write;
use std::path::{Path, PathBuf};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

const REPOSITORY: &str = "SGD_NAMES_REPOSITORY";
const SAID: &str = "SGD_NAMES_SAID";

/// Runs the table with the child test `client`: the number of rows, those where the client differs from Git, and those it refused,
/// each with what the engine said.
fn table(client: &str) -> (usize, Vec<String>, Vec<String>) {
    let init = init();
    let scratch = Scratch::new(client);
    let folder = scratch.work("work");
    let commit = |name: &str, text: &str| {
        std::fs::write(folder.join(name), text).unwrap();
        run_git(&folder, &["add", name]);
        run_git(&folder, &["commit", "--quiet", "-m", name]);
    };
    commit(".gitattributes", "*.bin filter=lfs -text\n");
    run_git(&folder, &["switch", "--quiet", "-c", "side"]);
    commit("a.bin", &format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12\n", "a1".repeat(32)));
    run_git(&folder, &["switch", "--quiet", "main"]);
    for (name, value) in [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("required", "true")] {
        run_git(&folder, &["config", &format!("filter.lfs.{name}"), value]);
    }
    let said = scratch.path("said");
    let output = std::process::Command::new(&init.python)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/certificate_names.py"))
        // (the engine asks the authorities of the system only, and refuses one of Git's settings)
        .args(["--may-refuse", "--", "env", "-u", "GIT_SSL_CAINFO"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", client, "--nocapture"])
        .env(REPOSITORY, &folder)
        .env(SAID, &said)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{:?}: {}", output.status, String::from_utf8_lossy(&output.stderr));
    let rows: Vec<&str> =
        text.lines().filter(|line| line.starts_with("taken ") || line.starts_with("refused ")).collect();
    let said = std::fs::read_to_string(&said).unwrap();
    assert_eq!(rows.len(), said.lines().count(), "{text}\n{said}");
    let rows: Vec<String> = rows
        .iter()
        .zip(said.lines())
        .map(|(row, said)| format!("{}| {said}", row.split("test result:").next().unwrap()))
        .collect();
    println!("{}", rows.join("\n"));
    let those = |wanted: fn(&str) -> bool| rows.iter().filter(|row| wanted(row)).cloned().collect();
    (rows.len(), those(|row| row.contains(" DIFFERENT ")), those(|row| row[9..].starts_with("refused ")))
}

/// One row, in a process of its own.
fn client(ask: impl FnOnce(&Git, &RepositoryLocation) -> anyhow::Result<()>) {
    let Some(folder) = std::env::var_os(REPOSITORY).map(PathBuf::from) else {
        return;
    };
    let (address, proxy) = (std::env::var("ADDRESS").unwrap(), std::env::var("PROXY").unwrap());
    let (config, first) = (folder.join(".git").join("config"), folder.join(".git").join("config-of-the-test"));
    if !first.exists() {
        std::fs::copy(&config, &first).unwrap();
    }
    let settings = format!(
        "{}[http]\n\tproxy = {proxy}\n[remote \"origin\"]\n\turl = {address}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n",
        std::fs::read_to_string(&first).unwrap()
    );
    std::fs::write(&config, settings).unwrap();
    let git = harness::git([]);
    let error = ask(&git, &git.open(&folder).unwrap()).expect_err("there is nothing at the address");
    let said = match untrusted_certificate(&error) {
        Some(asked) => format!("{address}: asked about the certificate of {}", asked.host),
        None => format!("{address}: {}", format!("{error:#}").replace('\n', " ")),
    };
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(std::env::var_os(SAID).unwrap()).unwrap();
    writeln!(file, "{said}").unwrap();
}

#[test]
fn a_fetch() {
    client(|git, at| git.fetch(at, &Cancel::new(), None).map(drop));
}

#[test]
fn a_large_file() {
    client(|git, at| git.switch_noticing(at, "side", None, &Cancel::new()).map(drop));
}

#[test]
fn the_names_of_a_certificate_count_as_with_git() {
    gated!();
    let (rows, differs, refused) = table("a_fetch");
    assert!(rows > 100, "{rows}");
    // (no address for libgit2, which doesn't connect: Git takes it)
    let is_no_address =
        |row: &String| row.contains("https://[::ffff:127.0.0.1]/") && row.contains("malformed hostname");
    let differs: Vec<&String> = differs.iter().filter(|row| !is_no_address(row)).collect();
    assert_eq!(differs, [""; 0]);
    let not_asked: Vec<&String> =
        refused.iter().filter(|said| !said.contains("asked about") && !is_no_address(said)).collect();
    assert_eq!(not_asked, [""; 0]);
}

/// Large files come through rustls. It takes nothing that Git refuses (the table fails then), and it refuses more: it never looks at
/// the common name, and an address in another spelling is no server to it.
#[test]
fn the_names_of_a_certificate_count_for_large_files_too() {
    gated!();
    let (rows, _, refused) = table("a_large_file");
    assert!(rows > 100 && rows - refused.len() > 15, "{rows} rows, {} refused", refused.len());
    let others: Vec<&String> = refused
        .iter()
        .filter(|said| !said.contains("asked about") && !said.contains("no secure connection to"))
        .collect();
    assert_eq!(others, [""; 0]);
}
