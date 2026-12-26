//! Which process made a file in `lfs/tmp`, said by the file's name: `sgd-<process>-on<system>-<started>-<rest>`.
//!
//! The process's number alone doesn't tell whether it ended. In a folder that a container shares, the number means another
//! process or none, and numbers are given out again. So the name also has the start time of the process, and a mark of the
//! running system and of the namespaces that the number and the time are counted in. Where one of these can't be told
//! (everywhere but on Linux), and in the names of older versions, there is only the number.

use crate::native_write::lock_owner::process_start;
use crate::native_write::worktree_writer::process_alive;
use std::sync::OnceLock;

/// What is known of the process that made a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    Lives,
    Ended,
    /// Nothing certain: it has no process here, as far as its number says.
    Seems,
}

/// A name for a file of this process. `rest` makes it the only one.
pub(super) fn name(rest: &str) -> String {
    static MINE: OnceLock<String> = OnceLock::new();
    let mine = MINE.get_or_init(|| {
        let number = std::process::id();
        match (system(), process_start(number)) {
            (Some(system), Some(started)) => format!("sgd-{number}-on{system}-{started}"),
            _ => format!("sgd-{number}"),
        }
    });
    format!("{mine}-{rest}")
}

/// The owner of the file `name`. None: it is no file of ours.
pub(super) fn of(name: &str) -> Option<Owner> {
    let mut parts = name.strip_prefix("sgd-")?.split('-');
    let number: u32 = parts.next()?.parse().ok()?;
    let is_here = parts.next().and_then(|part| part.strip_prefix("on")).is_some_and(|on| system() == Some(on));
    let started: Option<u64> = parts.next().filter(|_| is_here).and_then(|part| part.parse().ok());
    let lives = process_alive(number);
    Some(match started {
        None if lives => Owner::Lives,
        None => Owner::Seems,
        Some(_) if !lives => Owner::Ended,
        // (one that lives and doesn't tell its start is left alone)
        Some(started) if process_start(number).is_some_and(|now| now != started) => Owner::Ended,
        Some(_) => Owner::Lives,
    })
}

/// The same for all processes that see each other's numbers and start times, and for no others.
#[cfg(target_os = "linux")]
fn system() -> Option<&'static str> {
    use sha2::{Digest, Sha256};
    static MARK: OnceLock<Option<String>> = OnceLock::new();
    let mark = || {
        // (with the `/proc` of other namespaces the numbers there are not ours)
        if std::fs::read_link("/proc/self").ok()?.to_str()? != std::process::id().to_string() {
            return None;
        }
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let numbers = std::fs::read_link("/proc/self/ns/pid").ok()?;
        // (start times are shifted by it; older systems have none)
        let times = std::fs::read_link("/proc/self/ns/time").unwrap_or_default();
        let digest = Sha256::digest(format!("{}\n{}\n{}", boot.trim(), numbers.display(), times.display()));
        Some(digest[..8].iter().map(|byte| format!("{byte:02x}")).collect())
    };
    MARK.get_or_init(mark).as_deref()
}

#[cfg(not(target_os = "linux"))]
fn system() -> Option<&'static str> {
    None
}
