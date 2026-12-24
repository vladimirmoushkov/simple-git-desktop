//! Whether the helper really starts. A program whose helper doesn't start takes an empty text for the answer, and OpenSSH
//! sends that to the server as a password, three times: enough to lock an account. So the helper is started once with a
//! word that it repeats, before any program may ask through it.

use super::{CHANNEL, TOKEN, channel, words};
use crate::Cancel;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// In the place of the channel: "repeat the token". (The number is that of the messages. An app that was updated while this
/// one runs, and speaks another way, doesn't know it.)
pub(super) const CHECK: &str = "check-1";
const LONGEST: Duration = Duration::from_secs(10);

/// What tells one file from another at the same path: an update replaces the app while it runs.
#[derive(Debug, PartialEq, Eq)]
struct Look {
    length: u64,
    changed: Option<SystemTime>,
    number: u64,
}

fn look(helper: &Path) -> Option<Look> {
    let found = std::fs::metadata(helper).ok().filter(|found| found.is_file())?;
    #[cfg(unix)]
    let (number, may_run) = {
        use std::os::unix::fs::MetadataExt;
        (found.ino(), found.mode() & 0o111 != 0)
    };
    #[cfg(not(unix))]
    let (number, may_run) = (0, true);
    may_run.then(|| Look { length: found.len(), changed: found.modified().ok(), number })
}

/// The helper that has answered in this run of the app, as it looked then. A failure is not kept: the next connection tries
/// again.
#[derive(Debug, Default)]
pub(crate) struct Proof(Mutex<Option<(PathBuf, Look)>>);

impl Proof {
    /// Starts `helper` if it has not answered yet, or is another file by now. Who comes meanwhile waits for the result.
    pub(super) fn holds_for(&self, helper: &Path, cancel: &Cancel) -> bool {
        let mut proven = self.0.lock().unwrap();
        let Some(now) = look(helper) else { return false };
        if proven.as_ref().is_some_and(|(path, then)| path == helper && *then == now) {
            return true;
        }
        let answers = answers(helper, cancel);
        *proven = answers.then(|| (helper.to_path_buf(), now));
        answers
    }
}

fn answers(helper: &Path, cancel: &Cancel) -> bool {
    let mut token = [0; 16];
    if channel::random(&mut token).is_none() {
        return false;
    }
    let token = words(&token);
    let mut command = Command::new(helper);
    command.env(CHANNEL, CHECK).env(TOKEN, &token);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut started) = command.spawn() else { return false };
    if !ends_well(&mut started, cancel) {
        let _ = started.kill();
        let _ = started.wait();
        return false;
    }
    let expected = format!("{token}\n");
    let mut said = Vec::new();
    let out = started.stdout.take().map(|out| out.take(expected.len() as u64).read_to_end(&mut said));
    matches!(out, Some(Ok(_))) && said == expected.as_bytes()
}

fn ends_well(started: &mut Child, cancel: &Cancel) -> bool {
    let since = Instant::now();
    while !cancel.is_cancelled() && since.elapsed() < LONGEST {
        match started.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => return false,
        }
    }
    false
}
