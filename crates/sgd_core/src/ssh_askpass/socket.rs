//! The channel of [`super`] on Linux and macOS: a socket in a folder that only this user can enter.

use super::{Asked, MOST_ASKED, serve, words};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::parent_id;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(super) fn random(bytes: &mut [u8]) -> Option<()> {
    std::fs::File::open("/dev/urandom").and_then(|mut source| source.read_exact(bytes)).ok()
}

pub(super) fn listen(asked: Arc<Asked>) -> Option<PathBuf> {
    let mut bytes = [0; 8];
    random(&mut bytes)?;
    // (short: the whole path of a socket has to fit in about 100 bytes)
    let folder = std::env::temp_dir().join(format!("sgd-ask-{}", words(&bytes)));
    std::fs::DirBuilder::new().mode(0o700).create(&folder).ok()?;
    let channel = folder.join("s");
    let listener = UnixListener::bind(&channel).and_then(|it| it.set_nonblocking(true).map(|()| it));
    let Ok(listener) = listener else {
        close(&channel);
        return None;
    };
    std::thread::spawn(move || {
        while !asked.is_over.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let asked = asked.clone();
                    std::thread::spawn(move || hear(&asked, stream));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    Some(channel)
}

pub(super) fn close(channel: &Path) {
    if let Some(folder) = channel.parent() {
        let _ = std::fs::remove_dir_all(folder);
    }
}

fn hear(asked: &Asked, mut stream: UnixStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut message = Vec::new();
    if (&stream).take(MOST_ASKED as u64).read_to_end(&mut message).is_ok() {
        serve(asked, None, &message, &mut stream);
    }
}

pub(super) fn ask(channel: &OsStr, message: &[u8]) -> Option<Vec<u8>> {
    let ssh = parent_id();
    let mut stream = UnixStream::connect(channel).ok()?;
    stream.write_all(message).ok()?;
    stream.shutdown(std::net::Shutdown::Write).ok()?;
    let mut first = [0];
    match (stream.read(&mut first).ok()? == 1).then_some(first[0]) {
        Some(b'+') => {
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).ok()?;
            Some(answer)
        }
        // until ssh ends it (the key was touched) or is gone
        Some(b'~') => {
            while parent_id() == ssh {
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        }
        _ => None,
    }
}

/// The process that asks: ssh starts the helper itself.
pub(super) fn who_asks() -> u32 {
    parent_id()
}
