//! The kinds of sign-in, each asked for once, or again with every request: where Git gets through, the engine does. With Digest and
//! NTLM WinHTTP does the steps of a sign-in by itself; a request with a body it can want once more for that, and then the same
//! bytes go again (patches 55 and 161 of third_party/libgit2-sys).

use super::at_its_end::something_to_fetch;
use super::one_connection::{BY_OPERATION, End, Operation, in_order};
use super::sign_in::Size;
use super::*;

/// The words are options of the server (`--by-operation`): a question of `digest` is for one method unless it is for `all`, and ends
/// the connection unless that is `kept`. With `each` the connection ends with every answer, and NTLM counts for a connection.
fn kinds() -> &'static [&'static str] {
    if cfg!(windows) {
        &["basic", "digest-all-kept", "digest-all", "digest-kept", "digest", "ntlm", "ntlm-each"]
    } else {
        // (the others are refused by name there: `native_challenges`)
        &["basic"]
    }
}

/// The requests of an operation: the number of the connection, the method, the size, the kind of sign-in and the status.
fn story(place: &Place, name: &str) -> String {
    let mut ports: Vec<String> = Vec::new();
    let mut requests = Vec::new();
    for line in in_order(place, "story") {
        let (port, operation) = line.split_once(' ').unwrap();
        let Some(request) = operation.strip_prefix(name).and_then(|rest| rest.strip_prefix(' ')) else { continue };
        let known = ports.iter().position(|one| one == port).unwrap_or_else(|| {
            ports.push(port.into());
            ports.len() - 1
        });
        requests.push(format!("{known} {request}"));
    }
    requests.join(", ")
}

/// The same with Git: whether it got through, and the end of what it says.
fn with_git(operation: &Operation, secure: bool) -> (bool, String) {
    let scheme = if secure { "https" } else { "http" };
    let address = run_git(&operation.work, &["remote", "get-url", "origin"]);
    let address = address.replace("://", &format!("://{USER}:{PASSWORD}@"));
    assert!(address.starts_with(scheme));
    run_git(&operation.work, &["remote", "set-url", "origin", &address]);
    // (Git for Windows does NTLM only when it is told to)
    let mut args = vec!["-c", "http.sslVerify=false", "-c", "http.allowNTLMAuth=true", "-c", "credential.helper="];
    args.extend(if operation.is_push() { ["push", "origin", &operation.name] } else { ["fetch", "origin", "more"] });
    let (went, said) = harness::try_git(&operation.work, &args);
    (went, said.replace(PASSWORD, "…").replace('\n', " / ").chars().take(300).collect())
}

#[test]
fn every_kind_of_sign_in_goes_as_with_git() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        for &kind in kinds() {
            rows.push((kind, "fetch", Size::Small, secure));
            rows.extend([Size::Small, Size::Middle, Size::Large].map(|size| (kind, "push", size, secure)));
        }
    }
    side_by_side(&rows, |&(kind, what, size, secure)| {
        let row = format!("{kind}, {what} {size:?}, https {secure}");
        let place = Place::with_size("kinds", secure, &BY_OPERATION, size);
        something_to_fetch(&place);
        place.sign_in(PASSWORD);
        let ours = Operation::new(&place, &format!("{kind}-ours"), what);
        let git = Operation::new(&place, &format!("{kind}-git"), what);
        let end = ours.run();
        println!("EVIDENCE|kinds|{row}|ours {end:?}|{}", story(&place, &ours.name));
        let (went, said) = with_git(&git, secure);
        println!("EVIDENCE|kinds|{row}|Git {went}|{}|{said}", story(&place, &git.name));
        assert!(end == End::Well || !went, "{row}: {end:?}");
    });
}
