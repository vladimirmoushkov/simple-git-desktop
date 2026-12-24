//! The passphrase of a signing key, asked for by the application, on every system. (The other cases are in
//! native_signing.rs, whose programs are Unix scripts.)

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, NeedsPassphrase, SigningQuestion};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use support::*;

/// This program is its own helper, as the application is: started by ssh-keygen it answers before the tests begin.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static HELPER: extern "C" fn() = {
    extern "C" fn answer() {
        if let Some(code) = sgd_core::answer_ssh_question() {
            std::process::exit(code);
        }
    }
    answer
};

#[test]
fn a_signing_key_is_unlocked_by_the_person() {
    let sandbox = Sandbox::new("sign_unlock");
    let pair = Pair::new(&sandbox);
    let key = sandbox.path("signing key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "right 41", "-C", "test", "-f"])
        .arg(&key)
        .stdin(Stdio::null())
        .status()
        .expect("ssh-keygen");
    assert!(made.success());
    let d = &pair.native;
    for (name, value) in
        [("commit.gpgSign", "true"), ("gpg.format", "ssh"), ("user.signingKey", &*key.display().to_string())]
    {
        git_ok(d, &["config", name, value]);
    }
    write(d, "signed.txt", "signed\n");
    git_ok(d, &["add", "signed.txt"]);
    let git = native_with(&[("SSH_ASKPASS", ""), ("DISPLAY", ""), ("SSH_AUTH_SOCK", "")]);
    git.set_ssh_question_helper(&std::env::current_exe().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    // (an engine of its own for the answer would not do: it is given to the one that asks)
    let engine = Arc::new(Mutex::new(Some(git.clone())));
    let ask: SigningQuestion = {
        let (asked, engine) = (asked.clone(), engine.clone());
        Arc::new(move |question, _| {
            let needed = question.downcast_ref::<NeedsPassphrase>().unwrap_or_else(|| panic!("{question:#}"));
            asked.lock().unwrap().push(needed.rejected);
            let answer = if needed.rejected { "right 41" } else { "wrong 97" };
            engine.lock().unwrap().as_ref().unwrap().set_signing_passphrase(&needed.key_path, Some(answer));
            true
        })
    };
    git.set_signing_question(ask);
    let request = CommitRequest { message: "signed".into(), default_identity: None };
    let made = commit(&git, &pair.location(), &request, &Cancel::new());
    *engine.lock().unwrap() = None;
    let id = made.expect("signed").id;
    assert_eq!(*asked.lock().unwrap(), [false, true]);
    assert!(git_ok(d, &["cat-file", "commit", &id]).contains("\ngpgsig -----BEGIN SSH SIGNATURE-----\n"));
}
